//! Crash recovery: reconciliation between vector storage and HNSW, in four
//! passes.
//!
//! On [`Collection::open()`](super::super::Collection::open), the persisted
//! HNSW index may disagree with the WAL-replayed vector storage in four
//! ways, each handled by a dedicated pass in [`run_crash_recovery`]:
//!
//! 1. **Gap**: vectors in storage but not in HNSW (crash between the storage
//!    write and the HNSW batch insert — deferred indexer gap or normal
//!    insert gap).
//! 2. **Orphans**: ids in HNSW but not in storage (delete reached the vector
//!    WAL but not the next index save).
//! 3. **Stale**: ids present on both sides whose indexed vector is not the
//!    stored one, looked for among those the vector log names, or among all
//!    (`storage::index_recheck`).
//! 4. **Unlinked**: ids mapped in HNSW whose node the graph never linked (a
//!    save that raced a bulk upsert's async build).
//!
//! ## Known limitation
//!
//! If a crash occurs between the HNSW delete and the storage delete being
//! persisted, a previously deleted vector may appear in storage but not in
//! HNSW — indistinguishable from an insert gap. Recovery will re-index the
//! deleted vector. This is an inherent trade-off without two-phase commit
//! and is acceptable because (a) the window is very small, and (b) a
//! resurrected vector is preferable to a silently lost one.

use crate::collection::search::query::row_universe::RowUniverse;
use crate::index::HnswIndex;
use crate::lock_audit::RwLock;
use crate::storage::{MmapStorage, VectorStorage};
use std::sync::Arc;

/// What a pass indexed again, and what the graph refused of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reindexed {
    pub(crate) done: usize,
    pub(crate) refused: usize,
}

/// Detects vectors in storage that are missing from the HNSW index and
/// re-indexes them.
///
/// Looks every stored id up in the mappings, whatever the two counts: a row
/// added and another deleted since the last save leave them equal.
///
/// # Errors
///
/// Returns an error if vector retrieval from storage fails.
pub(crate) fn recover_hnsw_gap(
    vector_storage: &Arc<RwLock<MmapStorage>>,
    index: &Arc<HnswIndex>,
    dimension: usize,
) -> crate::error::Result<Reindexed> {
    let storage = vector_storage.read();
    let gap_ids = find_gap_ids(&storage, index);
    if gap_ids.is_empty() {
        return Ok(Reindexed::default());
    }

    let vectors = retrieve_valid_vectors(&storage, &gap_ids, dimension)?;
    let gap_total = gap_ids.len();
    drop(storage);

    let recovered = reindex_vectors(index, &vectors);
    tracing::warn!(
        recovered = recovered.done,
        gap_total,
        "Crash recovery: re-indexed gap vectors into HNSW"
    );
    Ok(recovered)
}

/// Returns storage IDs not present in the HNSW index.
fn find_gap_ids(storage: &MmapStorage, index: &HnswIndex) -> Vec<u64> {
    storage
        .ids()
        .into_iter()
        .filter(|id| !index.mappings.contains(*id))
        .collect()
}

/// Retrieves vectors for gap IDs, propagating IO errors.
///
/// Skips vectors with wrong dimension (corruption) or missing data
/// (concurrent deletion between `ids()` and `retrieve()`).
fn retrieve_valid_vectors(
    storage: &MmapStorage,
    gap_ids: &[u64],
    dimension: usize,
) -> crate::error::Result<Vec<(u64, Vec<f32>)>> {
    let mut vectors = Vec::with_capacity(gap_ids.len());
    for &id in gap_ids {
        match storage.retrieve(id) {
            Ok(Some(v)) if v.len() == dimension => vectors.push((id, v)),
            Ok(Some(v)) => tracing::warn!(
                id,
                expected = dimension,
                actual = v.len(),
                "Skipping gap vector with mismatched dimension"
            ),
            Ok(None) => {} // Deleted between ids() and retrieve()
            Err(e) => {
                return Err(crate::error::Error::Storage(format!(
                    "failed to retrieve gap vector {id}: {e}"
                )))
            }
        }
    }
    Ok(vectors)
}

/// Batch-inserts recovered vectors into the HNSW index.
fn reindex_vectors(index: &HnswIndex, vectors: &[(u64, Vec<f32>)]) -> Reindexed {
    if vectors.is_empty() {
        return Reindexed::default();
    }
    let refs: Vec<(u64, &[f32])> = vectors.iter().map(|(id, v)| (*id, v.as_slice())).collect();
    let done = index.insert_batch_parallel(refs);
    let refused = vectors.len().saturating_sub(done);
    Reindexed { done, refused }
}

// ---------------------------------------------------------------------------
// Lifecycle helpers extracted from lifecycle.rs
// ---------------------------------------------------------------------------

use crate::collection::types::CollectionConfig;
use crate::error::{Error, Result};
use crate::storage::LogPayloadStorage;

/// That a collection is in the directory `path`. Asked before anything is
/// written there: another program's directory is left as it is.
///
/// # Errors
///
/// The I/O error of the look at its `config.json`.
pub(super) fn expect_config(path: &std::path::Path) -> Result<()> {
    std::fs::metadata(path.join("config.json"))?;
    Ok(())
}

/// Reads and deserializes the collection config from disk.
pub(super) fn load_config(path: &std::path::Path) -> Result<CollectionConfig> {
    let config_path = path.join("config.json");
    let config_data = std::fs::read_to_string(&config_path)?;
    let config: CollectionConfig =
        serde_json::from_str(&config_data).map_err(|e| Error::Serialization(e.to_string()))?;
    validate_schema_version(&config)?;
    Ok(config)
}

/// Rejects collections written by a newer VelesDB with a higher schema
/// version. Treats `schema_version == 0` as v1 (silent migration of
/// pre-versioned collections).
fn validate_schema_version(config: &CollectionConfig) -> Result<()> {
    use crate::collection::types::CURRENT_SCHEMA_VERSION;

    let version = if config.schema_version == 0 {
        1
    } else {
        config.schema_version
    };
    if version > CURRENT_SCHEMA_VERSION {
        return Err(Error::IncompatibleSchemaVersion {
            found: version,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }
    Ok(())
}

/// Reconciles `point_count` from the actual storage (config.json may be
/// stale if the previous process exited without calling `save_config`): the
/// collection's rows ([`RowUniverse::count`]), which the writes keep exact
/// from here on.
///
/// LOCK ORDER: vector_storage(2) → payload_storage(3).
pub(super) fn reconcile_point_count(
    config: &CollectionConfig,
    vector_storage: &Arc<RwLock<MmapStorage>>,
    payload_storage: &Arc<RwLock<LogPayloadStorage>>,
) -> usize {
    let vectors = vector_storage.read();
    let payloads = payload_storage.read();
    RowUniverse::of(config).count(&vectors, &payloads)
}

/// What the reconciliation did to the index.
#[derive(Default)]
pub(super) struct Reconciled {
    /// Whether a pass changed it.
    pub(super) changed: bool,
    /// The rows the graph refused: the index does not hold what is stored.
    pub(super) refused: usize,
}

/// Runs the 4-pass crash reconciliation between vector storage and HNSW:
///
/// 1. **Gap** ([`recover_hnsw_gap`]): vectors in storage but not in HNSW
///    (crash during deferred merge, delta drain, or normal insert).
/// 2. **Orphans** ([`remove_orphan_ids`]): ids in HNSW but not in storage
///    (crash after a delete reached the vector WAL but before the next
///    index save).
/// 3. **Stale** ([`reindex_stale_ids`]): of the `unverified` ids, those whose
///    indexed vector is not the stored one. They are the ids the vector log
///    named (an upsert after the last index save), or every one when a save
///    or a compaction asked for it (`storage::index_recheck`).
/// 4. **Unlinked** ([`relink_unlinked_ids`]): ids mapped in HNSW whose node
///    the graph never linked (a save that raced a bulk upsert's async build).
///
/// The caller saves an index a pass changed: the vector log, emptied by its
/// replay, no longer names what changed.
#[cfg(feature = "persistence")]
pub(super) fn run_crash_recovery(
    config: &CollectionConfig,
    vector_storage: &Arc<RwLock<MmapStorage>>,
    index: &Arc<HnswIndex>,
    unverified: &[u64],
) -> Result<Reconciled> {
    if config.metadata_only || config.dimension == 0 {
        return Ok(Reconciled::default());
    }
    let recovered = recover_hnsw_gap(vector_storage, index, config.dimension)?;
    let orphans = remove_orphan_ids(vector_storage, index);
    let stale = reindex_stale_ids(vector_storage, index, unverified, config.dimension)?;
    let relinked = relink_unlinked_ids(vector_storage, index, config.dimension)?;
    let reconciled = Reconciled {
        changed: recovered.done + orphans + stale.done + relinked.done > 0,
        refused: recovered.refused + stale.refused + relinked.refused,
    };
    if reconciled.changed {
        tracing::info!(
            collection = %config.name,
            recovered = recovered.done,
            orphans,
            stale = stale.done,
            relinked = relinked.done,
            "Collection index reconciliation completed on open"
        );
    }
    Ok(reconciled)
}

/// No-op stub when persistence is disabled.
#[cfg(not(feature = "persistence"))]
pub(super) fn run_crash_recovery(
    _config: &CollectionConfig,
    _vector_storage: &Arc<RwLock<MmapStorage>>,
    _index: &Arc<HnswIndex>,
    _unverified: &[u64],
) -> Result<Reconciled> {
    Ok(Reconciled::default())
}

/// Pass 2: removes ids present in the HNSW mappings but absent from storage.
///
/// Such orphans arise when a crash persists a delete to the vector WAL but
/// not to the next HNSW save: on reopen the WAL replay removes the id from
/// storage while the loaded index still maps it. Without this pass the
/// tombstone would resurface in search results.
#[cfg(feature = "persistence")]
fn remove_orphan_ids(vector_storage: &Arc<RwLock<MmapStorage>>, index: &Arc<HnswIndex>) -> usize {
    if index.is_empty() {
        return 0;
    }
    let stored = vector_storage.read().held_ids();
    // Collect before removing: mutating the sharded mappings while iterating
    // them would deadlock on the shard lock.
    let orphan_ids: Vec<u64> = index
        .mappings
        .iter()
        .map(|(id, _)| id)
        .filter(|&id| !stored.contains(id))
        .collect();
    for &id in &orphan_ids {
        index.remove(id);
    }
    if !orphan_ids.is_empty() {
        tracing::warn!(
            orphans = orphan_ids.len(),
            "Crash recovery: removed HNSW ids absent from vector storage"
        );
    }
    orphan_ids.len()
}

/// How many vectors pass 3 holds in memory at a time.
#[cfg(feature = "persistence")]
const VERIFIED_AT_ONCE: usize = 1_024;

/// Pass 3: re-upserts the `unverified` ids whose indexed vector is stale.
///
/// Storage, once the log is replayed, is the source of truth. For every such
/// id present in both storage and the index, the graph-stored vector
/// (`ContiguousVectors`) is compared to the storage bytes; on mismatch the
/// storage value is re-upserted into the index (tombstoning the stale graph
/// node).
///
/// The comparison is exact: both sides hold the bytes the write gave, the
/// graph's in its own form (`HnswIndex::maps_vector`), which the same input
/// always gives. An id whose graph slot is missing is treated as stale.
#[cfg(feature = "persistence")]
fn reindex_stale_ids(
    vector_storage: &Arc<RwLock<MmapStorage>>,
    index: &Arc<HnswIndex>,
    unverified: &[u64],
    dimension: usize,
) -> Result<Reindexed> {
    let mapped = unverified.iter().copied();
    let mapped: Vec<u64> = mapped.filter(|&id| index.mappings.contains(id)).collect();
    let mut stale = Vec::new();
    for ids in mapped.chunks(VERIFIED_AT_ONCE) {
        let stored = retrieve_valid_vectors(&vector_storage.read(), ids, dimension)?;
        let differs = |(id, vector): &(u64, Vec<f32>)| !index.maps_vector(*id, vector);
        stale.extend(stored.into_iter().filter(differs));
    }

    let reindexed = reindex_vectors(index, &stale);
    if !stale.is_empty() {
        tracing::warn!(
            reindexed = reindexed.done,
            stale = stale.len(),
            "Crash recovery: re-upserted stale vectors into HNSW"
        );
    }
    Ok(reindexed)
}

/// Pass 4: re-indexes the mapped ids whose node the graph never linked.
///
/// A mapping is not proof of graph membership. `upsert_bulk`'s V2 path
/// places each vector in the arena, maps its id to the slot it got, and leaves
/// the graph insert to the `AsyncIndexBuilder`. A save that races it — the drain
/// returns while another build holds the builder, or an upsert lands between
/// the drain and the save — persists mappings for nodes nothing links to
/// (#2246). Pass 1 skips mapped ids, and pass 3 compares arena slots the
/// direct writer already filled, so without this pass such points stay
/// stored, mapped and unreachable by graph search after a crash.
///
/// Re-indexing goes through the same upsert as pass 3: each id moves to a
/// fresh, linked node, and the unlinked slot is left behind as a tombstone.
#[cfg(feature = "persistence")]
fn relink_unlinked_ids(
    vector_storage: &Arc<RwLock<MmapStorage>>,
    index: &Arc<HnswIndex>,
    dimension: usize,
) -> Result<Reindexed> {
    let mapped: Vec<(u64, usize)> = index.mappings.iter().collect();
    let unlinked: std::collections::HashSet<usize> = index
        .inner
        .read()
        .unlinked_nodes(mapped.iter().map(|&(_, idx)| idx))
        .into_iter()
        .collect();
    if unlinked.is_empty() {
        return Ok(Reindexed::default());
    }
    let ids: Vec<u64> = mapped
        .into_iter()
        .filter(|(_, idx)| unlinked.contains(idx))
        .map(|(id, _)| id)
        .collect();
    let vectors = retrieve_valid_vectors(&vector_storage.read(), &ids, dimension)?;
    let relinked = reindex_vectors(index, &vectors);
    tracing::warn!(
        relinked = relinked.done,
        unlinked = ids.len(),
        "Crash recovery: re-indexed mapped vectors the graph never linked"
    );
    Ok(relinked)
}
