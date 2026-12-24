//! The loaders `Collection::open` reads a collection's files with: the
//! HNSW index, the named sparse indexes, the stores, the graph's edge store
//! and property and range indexes (split from `lifecycle.rs`).

use super::graph_property_index_wiring::{index_payload_ranges, GraphRangeIndexes};
use crate::collection::graph::{ConcurrentEdgeStore, LabelIndex, PropertyIndex, RangeIndex};
use crate::collection::types::{Collection, CollectionConfig};
use crate::error::Result;
use crate::index::sparse::SparseInvertedIndex;
use crate::index::HnswIndex;
use crate::lock_audit::RwLock;
use crate::storage::presence::{is_system_failure, is_there};
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::lifecycle::{GraphParts, Storages};

/// The payload of `id`, for an index an open builds from the payloads.
/// `None` for one whose bytes do not decode, logged: no index can hold it.
///
/// # Errors
///
/// The I/O error of a payload the system cannot read. It may be whole, and
/// an index built without it would be saved without it.
pub(super) fn payload_to_index(
    payloads: &LogPayloadStorage,
    id: u64,
) -> std::io::Result<Option<serde_json::Value>> {
    #[cfg(test)]
    crate::storage::presence::fault::refused(std::path::Path::new("a payload to index"))?;
    match payloads.retrieve(id) {
        Err(error) if !crate::storage::presence::is_system_failure(&error) => {
            tracing::warn!(id, %error, "a payload that cannot be read is in no index");
            Ok(None)
        }
        read => read,
    }
}

impl Collection {
    /// Loads the persisted HNSW index or creates an empty one.
    ///
    /// The presence gate is `native_meta.bin` — the commit point written
    /// LAST by `HnswIndex::save` (generation-stamped, issue #617). When the
    /// load fails or the persisted meta does not match the collection config,
    /// an empty index is built instead and gap recovery rebuilds it from
    /// vector storage (see [`Self::try_load_hnsw`]). When no persisted index
    /// exists and `config.hnsw_params` is set, the persisted custom params
    /// are honoured so they survive collection reopen.
    ///
    /// Both branches honour `config.storage_mode`: the load path upgrades the
    /// backend to `RaBitQ` when the collection mode requires it (and installs
    /// `rabitq.idx` when present — see `HnswIndex::load_with_storage_mode`),
    /// and the create path builds the backend from the collection mode.
    pub(super) fn load_or_create_hnsw(
        path: &std::path::Path,
        config: &CollectionConfig,
    ) -> Result<Arc<HnswIndex>> {
        // Before anything claims an arena in this directory, and only here:
        // the sweep removes every arena file it finds, so running it once a
        // graph holds one would delete a live arena. This is the open-path
        // twin of the sweep in `init_collection_parts` — without it, a
        // collection that crashed would carry its orphan forever, and gain a
        // new one on every subsequent crash.
        crate::index::hnsw::sweep_stale_arenas(path);
        if let Some(idx) = Self::try_load_hnsw(path, config)? {
            return Ok(Arc::new(idx));
        }
        Ok(Arc::new(Self::build_hnsw_index(
            config,
            config.hnsw_params,
            Some(path.to_path_buf()),
        )?))
    }

    /// Attempts to load the persisted HNSW index, validating it against the
    /// collection config.
    ///
    /// Returns `None` — with a `warn` log — when `native_meta.bin` is absent,
    /// the load fails (corruption, generation mismatch, …), or the persisted
    /// dimension/metric disagree with the collection config. The caller then
    /// falls back to an empty index rebuilt by gap recovery, which is the
    /// pre-existing slow-but-safe behaviour.
    ///
    /// # Errors
    ///
    /// The system's error on a file of the index
    /// ([`is_system_failure`]): what could not be read may be whole, and is
    /// not built again.
    fn try_load_hnsw(
        path: &std::path::Path,
        config: &CollectionConfig,
    ) -> Result<Option<HnswIndex>> {
        if !is_there(&path.join("native_meta.bin"))? {
            return Ok(None);
        }
        let idx = match HnswIndex::load_with_storage_mode(path, config.storage_mode) {
            Ok(idx) => idx,
            Err(e) if is_system_failure(&e) => return Err(e.into()),
            Err(e) => {
                tracing::warn!(
                    "failed to load persisted HNSW index from {path:?}: {e}; \
                     falling back to full rebuild from vector storage"
                );
                return Ok(None);
            }
        };
        Ok(Self::hnsw_of_config(idx, config))
    }

    /// `idx`, unless it is not of the dimension and metric of the collection.
    fn hnsw_of_config(idx: HnswIndex, config: &CollectionConfig) -> Option<HnswIndex> {
        if idx.dimension() != config.dimension || idx.metric() != config.metric {
            tracing::warn!(
                loaded_dimension = idx.dimension(),
                loaded_metric = ?idx.metric(),
                config_dimension = config.dimension,
                config_metric = ?config.metric,
                "persisted HNSW index does not match the collection config; \
                 falling back to full rebuild from vector storage"
            );
            return None;
        }
        Some(idx)
    }

    /// Loads default, legacy named, and manifested named sparse indexes.
    ///
    /// An index that is on disk and does not load is never skipped: the
    /// open fails, or moves the index aside and keeps it
    /// (`sparse_lifecycle`).
    pub(super) fn load_named_sparse_indexes(
        path: &std::path::Path,
    ) -> Result<BTreeMap<String, SparseInvertedIndex>> {
        super::sparse_lifecycle::load_named_sparse_indexes(path)
    }

    /// Loads a persisted index from disk, or a default when there is no
    /// file or its bytes do not decode.
    ///
    /// This is the single implementation for the load-or-default pattern shared
    /// by the indexes a collection can rebuild as empty (`PropertyIndex`,
    /// `RangeIndex`); the edge snapshot has its own loader, `load_edge_store`,
    /// which refuses an unreadable file.
    ///
    /// # Errors
    ///
    /// The system's error on the file: the next flush would write the
    /// default over an index that may be whole.
    fn load_or_default<T>(
        path: &std::path::Path,
        file_name: &str,
        load_fn: impl FnOnce(&std::path::Path) -> std::io::Result<T>,
        default: impl FnOnce() -> T,
    ) -> Result<T> {
        let full_path = path.join(file_name);
        if !is_there(&full_path)? {
            return Ok(default());
        }
        match load_fn(&full_path) {
            Ok(val) => Ok(val),
            Err(e) if is_system_failure(&e) => Err(e.into()),
            Err(e) => {
                tracing::warn!(
                    "Failed to load {} from {:?}: {}. Starting with empty default.",
                    file_name,
                    full_path,
                    e
                );
                Ok(default())
            }
        }
    }

    /// Opens the vector and payload stores of the collection at `path`.
    ///
    /// # Errors
    ///
    /// Returns the error of either store's open.
    pub(super) fn open_storages(path: &std::path::Path, dimension: usize) -> Result<Storages> {
        let vector_storage = Arc::new(RwLock::new(MmapStorage::new(path, dimension)?));
        let payload_storage = Arc::new(RwLock::new(LogPayloadStorage::new(path)?));
        Ok((vector_storage, payload_storage))
    }

    /// Loads the graph dimension: the property and range indexes, the label
    /// and graph range indexes rebuilt from the payloads, and the edge store.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Self::load_edge_store`], or of a payload, a
    /// property or a range index the system cannot read
    /// ([`payload_to_index`], [`Self::load_or_default`]).
    pub(super) fn load_graph_parts(
        path: &std::path::Path,
        payload_storage: &Arc<RwLock<LogPayloadStorage>>,
    ) -> Result<GraphParts> {
        let (label_index, graph_range_indexes) = Self::rebuild_payload_indexes(payload_storage)?;
        Ok(GraphParts {
            property_index: Self::load_property_index(path)?,
            label_index,
            graph_range_indexes,
            range_index: Self::load_range_index(path)?,
            edge_store: Self::load_edge_store(path)?,
        })
    }

    /// Loads the `edge_store.bin` snapshot, or an empty store when the
    /// collection has none (one created before edges were persisted).
    ///
    /// Unlike the property and range indexes, which `load_or_default`
    /// rebuilds as empty, the edges are primary data, and the edge WAL is
    /// truncated once a snapshot is written: an undecodable snapshot left in
    /// place would be overwritten at the next flush. It is therefore moved
    /// aside (see `quarantine_edge_snapshot`), and the collection opens with
    /// the edges the WAL still holds; the moved file keeps every byte for a
    /// manual recovery.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`](crate::Error::Io) when the snapshot cannot be
    /// read for another reason than its content (permissions, I/O), or
    /// cannot be moved aside (a read-only directory): the collection is not
    /// opened without its edges while their file is still in the way of the
    /// next flush.
    pub(super) fn load_edge_store(path: &std::path::Path) -> Result<ConcurrentEdgeStore> {
        let snapshot = path.join("edge_store.bin");
        match ConcurrentEdgeStore::load_from_file(&snapshot) {
            Ok(store) => Ok(store),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ConcurrentEdgeStore::new()),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                tracing::error!(
                    snapshot = %snapshot.display(),
                    error = %e,
                    "the edge snapshot cannot be decoded; moving it aside"
                );
                let quarantined = quarantine_edge_snapshot(&snapshot).inspect_err(|rename| {
                    tracing::error!(
                        snapshot = %snapshot.display(),
                        error = %rename,
                        "the undecodable edge snapshot cannot be moved aside; \
                         the collection is not opened"
                    );
                })?;
                tracing::error!(
                    quarantined = %quarantined.display(),
                    "the undecodable edge snapshot was moved aside, bytes intact: \
                     the collection opens with only the edges its WAL holds"
                );
                Ok(ConcurrentEdgeStore::new())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn load_property_index(path: &std::path::Path) -> Result<PropertyIndex> {
        Self::load_or_default(
            path,
            "property_index.bin",
            PropertyIndex::load_from_file,
            PropertyIndex::new,
        )
    }

    /// Rebuilds the two indexes derived from node payloads — the label index
    /// and the graph range indexes — from payload storage on collection open.
    ///
    /// One scan of the stored payloads (the WAL already replayed by
    /// `LogPayloadStorage::new`) feeds both, through the same insertion steps
    /// the write paths use, so a reopened collection holds the entries its
    /// writes had made. Neither index has a persistence file. The range
    /// indexes used to start empty here instead: a MATCH range predicate then
    /// fell back to a full scan until the first node-payload write created the
    /// index, from which point it served that write's nodes as the whole
    /// candidate set and hid every node written before the reopen.
    fn rebuild_payload_indexes(
        payload_storage: &Arc<RwLock<LogPayloadStorage>>,
    ) -> Result<(LabelIndex, GraphRangeIndexes)> {
        let storage = payload_storage.read();
        let mut index = LabelIndex::new();
        let mut range_indexes = GraphRangeIndexes::new();
        for id in storage.ids() {
            if let Some(payload) = payload_to_index(&storage, id)? {
                index.index_from_payload(id, &payload);
                index_payload_ranges(&mut range_indexes, id, &payload);
            }
        }
        drop(storage);
        // ONE aggregated line for the whole rebuild, not one per node: on a
        // memory store every hashed u64 id exceeds u32::MAX, so the per-node
        // form described the NOMINAL state 788 times per startup and buried
        // the incident log #1780 exists to keep readable (#1834). Per-node
        // detail stays available at DEBUG.
        let skipped = index.unindexable_labeled();
        if skipped > 0 {
            tracing::warn!(
                skipped,
                "LabelIndex: {skipped} labeled node(s) exceed u32::MAX and are not \
                 indexed — label lookups fall back to a full scan"
            );
        }
        Ok((index, range_indexes))
    }

    fn load_range_index(path: &std::path::Path) -> Result<RangeIndex> {
        Self::load_or_default(
            path,
            "range_index.bin",
            RangeIndex::load_from_file,
            RangeIndex::new,
        )
    }
}

/// Moves an undecodable `edge_store.bin` aside, to
/// `edge_store.bin.unreadable-<unix milliseconds>` in the same directory, so
/// the next flush cannot overwrite it, and returns the new path
/// (`storage::quarantine`).
///
/// # Errors
///
/// Returns the I/O error of the name reservation or the rename.
fn quarantine_edge_snapshot(snapshot: &std::path::Path) -> std::io::Result<PathBuf> {
    quarantine_edge_snapshot_at(snapshot, crate::storage::quarantine::unix_millis())
}

/// [`quarantine_edge_snapshot`] at a given time, for tests.
fn quarantine_edge_snapshot_at(
    snapshot: &std::path::Path,
    millis: u128,
) -> std::io::Result<PathBuf> {
    crate::storage::quarantine::move_aside_at(snapshot, millis)
}

#[cfg(test)]
#[path = "lifecycle_quarantine_tests.rs"]
mod quarantine_tests;
