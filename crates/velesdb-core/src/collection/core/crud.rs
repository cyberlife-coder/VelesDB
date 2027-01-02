//! Upsert operations for Collection.
//!
//! Read and delete operations are in `crud_read_delete.rs`.
//! Bulk-specific methods (`upsert_bulk`, `upsert_bulk_from_raw`) are in `crud_bulk.rs`.
//! Quantization caching helpers, secondary-index update helpers,
//! `DedupMap`, and the PQ cache guard are in `crud_helpers.rs`.

use super::crud_helpers::DedupMap;
use super::graph_api_node_payload::NodePayloads;
use super::row_reads::old_payloads;
use super::rows::{split_graph_rows, AbsentFields, NodeRows};
use super::size::RowStores;
use super::storing::Storing;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::{Report, Untold};
use crate::error::Result;
use crate::point::Point;
use crate::quantization::StorageMode;
use crate::storage::LogPayloadStorage;
use crate::velesql::QueryVectorTarget;

use std::collections::HashMap;

impl Collection {
    /// Inserts or updates points in the collection.
    ///
    /// Accepts any iterator of points (Vec, slice, array, etc.)
    ///
    /// A point with an empty vector stores none. In a graph that is a node
    /// without an embedding, written as [`Self::store_node_payloads`] writes
    /// one — the vector store is left alone, so an embedding the node already
    /// has is kept — while a point with a vector goes through the vector
    /// pipeline (`rows.rs`, which also resolves a repeated id as the same
    /// upserts made one by one would). A vector collection refuses it, every
    /// row of it storing a vector (`VELES-016`); a metadata-only collection
    /// stores only payloads.
    ///
    /// # Errors
    ///
    /// Returns an error if any point has a mismatched dimension, carries no
    /// vector on a vector collection
    /// ([`Error::VectorRequired`](crate::Error::VectorRequired)), or carries
    /// one into a metadata-only collection, or if a log refuses the batch.
    /// Nothing of it is stored then.
    pub fn upsert(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        let points = points.into_iter().collect();
        self.run_write(|| self.upsert_rows(points, AbsentFields::Replace))
    }

    /// [`Self::upsert`], the observer left for the caller to tell.
    pub(crate) fn upsert_untold(&self, points: Vec<Point>) -> Result<Untold> {
        self.run_untold(|| self.upsert_rows(points, AbsentFields::Replace))
            .map(|(untold, ())| untold)
    }

    /// Writes back rows read from this collection ([`Self::try_get`]) and
    /// changed since: [`Self::upsert`], except that the sparse vectors a
    /// row does not carry are left as they are, where an upsert drops them.
    ///
    /// The payload is replaced by the one the row carries. A row read by
    /// [`Self::get`] or a query has none when its payload could not be read:
    /// written back, it loses the one it stores.
    ///
    /// A search hit and a row of a query carry no sparse vectors, so
    /// upserting one loses those it stores — an upsert states what the point
    /// is. This is the write of a row whose vector or payload changed and
    /// nothing else. Sparse vectors the row does carry are stored, by name, next to
    /// the ones it does not name.
    ///
    /// What another write stored in the row since it was read is lost, and a
    /// row deleted since is stored again. An `UPDATE` changes a row from what
    /// it holds when it is written, and loses nothing.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::upsert`].
    pub fn write_back(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        let points = points.into_iter().collect();
        self.run_write(|| self.upsert_rows(points, AbsentFields::KeepSparse))
    }

    /// [`Self::upsert`] and [`Self::write_back`]: the checks of the
    /// collection's kind, then its rows written by its rule, what they do
    /// not carry treated as `absent` says.
    fn upsert_rows(&self, points: Vec<Point>, absent: AbsentFields) -> Result<(Report, ())> {
        // Parity item E + dimension validation at the cold boundary, before any
        // storage lock or WAL write — a violation rejects the whole batch.
        self.validate_points_for_upsert(&points)?;
        let (rows, storage_mode) = {
            let config = self.storage.config.read();
            (RowUniverse::of(&config), config.storage_mode)
        };
        match rows {
            // The storage entry of a metadata collection, which applies the
            // runtime limits itself.
            RowUniverse::Payloads => self.upsert_payload_rows(points, absent),
            RowUniverse::StoredNodes => self.upsert_graph_rows(points, storage_mode, absent),
            RowUniverse::Vectors => {
                self.write_vector_rows(&points, &[], storage_mode, absent)?;
                Ok((Report::Upserted(points.len()), ()))
            }
        }
    }

    /// The vector pipeline of [`Self::upsert_rows`] for a checked batch whose
    /// points all store a vector, with the graph rows without one written
    /// `beside` them ([`Self::upsert_graph_rows`]); the caller reports the
    /// write.
    pub(super) fn write_vector_rows(
        &self,
        points: &[Point],
        beside: &[Point],
        storage_mode: StorageMode,
        absent: AbsentFields,
    ) -> Result<()> {
        self.upsert_storage_and_index(points, beside, storage_mode, absent)?;
        self.note_written_rows(NodeRows::of(beside).carry_payloads());
        Ok(())
    }

    /// The checks [`Self::upsert`] runs on its points before any write, by
    /// the kind of collection ([`RowUniverse::of`]): a metadata-only
    /// collection refuses a vector
    /// ([`Error::VectorNotAllowed`](crate::Error::VectorNotAllowed),
    /// [`Self::validate_payload_rows`]); a vector collection runs the
    /// runtime ingest limits and the per-point dimension and finite checks.
    /// Streaming
    /// runs them too, when a point is queued — the only moment its caller can
    /// still hear of a refusal, since the drain writes it later — and refuses
    /// with [`BackpressureError::InvalidPoint`](crate::collection::streaming::BackpressureError::InvalidPoint);
    /// a surface calls this first to report the refusal with core's code.
    /// A graph checks each point by what it stores
    /// ([`Self::validate_graph_rows`]).
    ///
    /// # Errors
    ///
    /// The refusal of the first point that fails a check.
    pub(crate) fn validate_points_for_upsert(&self, points: &[Point]) -> Result<()> {
        match self.row_universe() {
            RowUniverse::Payloads => self.validate_payload_rows(points),
            RowUniverse::StoredNodes => self.validate_graph_rows(points),
            RowUniverse::Vectors => self.validate_vector_upsert_batch(points),
        }
    }

    /// The checks a metadata collection's rows pass, on every write path: a
    /// point with an empty vector is a payload row, and one carrying a vector
    /// is refused ([`QueryVectorTarget::check_write`]: `VELES-014`).
    pub(super) fn validate_payload_rows(&self, points: &[Point]) -> Result<()> {
        self.with_write_target(|target| {
            points
                .iter()
                .filter(|point| !point.is_metadata_only())
                .try_for_each(|point| target.check_write(point.dimension()))
        })
    }

    /// Runs `check` against what a vector written into this collection must
    /// match ([`QueryVectorTarget::check_write`], the rule every write
    /// surface applies, DML included): its name and the dimension of the
    /// vectors it stores, `None` when it stores none — taken from an owned
    /// snapshot of the config, so the checks run without its lock.
    fn with_write_target(
        &self,
        check: impl FnOnce(&QueryVectorTarget<'_>) -> Result<()>,
    ) -> Result<()> {
        let (name, dimension) = {
            let config = self.storage.config.read();
            (config.name.clone(), config.query_vector_target().dimension)
        };
        check(&QueryVectorTarget {
            collection: &name,
            dimension,
        })
    }

    /// The checks a graph batch passes. Every row's payload passes those of a
    /// node-payload write (payload limits, labels against a strict schema),
    /// whether the row carries a vector or not, and every row's sparse
    /// vectors their name and finite checks; a row with a vector also passes
    /// the vector checks of a vector upsert — the vector cap, counted over
    /// these rows only, the write rule (a graph without embeddings refuses
    /// it with `VELES-014`, one with embeddings checks its dimension) and
    /// finite components.
    pub(super) fn validate_graph_rows(&self, points: &[Point]) -> Result<()> {
        let empty = serde_json::Value::Object(serde_json::Map::new());
        let payloads: Vec<(u64, &serde_json::Value)> = points
            .iter()
            .map(|point| (point.id, point.payload.as_ref().unwrap_or(&empty)))
            .collect();
        self.validate_node_payload_batch(&payloads)?;
        let embedded = points.iter().filter(|point| !point.is_metadata_only());
        self.enforce_vector_count(
            embedded.clone().count(),
            self.runtime_limits().max_vectors_per_collection,
        )?;
        self.with_write_target(|target| {
            points.iter().try_for_each(|point| {
                if point.is_metadata_only() {
                    Self::validate_sparse_vectors(point)
                } else {
                    Self::validate_vector_point(point, target)
                }
            })
        })
    }

    /// Validates a vector-collection upsert batch at the cold boundary:
    /// runtime ingest limits (parity item E) followed by the per-point
    /// dimension check. Shared by [`Self::upsert`] and [`Self::upsert_bulk`]
    /// so both ingest paths apply the identical pre-storage validation.
    ///
    /// Sparse index names are checked here too: they are request-controlled
    /// (`Point::sparse_vectors` map keys) and later reach the filesystem as
    /// `sparse-{name}.*` path components, so a hostile name must be refused
    /// before it can enter the `sparse_indexes` map or a WAL path (issue
    /// #2593 — the guard `sparse_file_prefix` documents as its own).
    ///
    /// # Errors
    ///
    /// Returns [`Error::GuardRail`](crate::Error::GuardRail) on a limit
    /// violation, or [`QueryVectorTarget::check_required_write`]'s refusal —
    /// [`Error::VectorRequired`](crate::Error::VectorRequired) for a point
    /// without a vector, every row of a vector collection storing one, or
    /// the dimension mismatch error — or
    /// [`Error::SchemaValidation`](crate::Error::SchemaValidation) on an
    /// invalid sparse index name, or
    /// [`Error::InvalidVector`](crate::Error::InvalidVector) on a non-finite
    /// dense component or sparse weight.
    pub(super) fn validate_vector_upsert_batch(&self, points: &[Point]) -> Result<()> {
        self.enforce_upsert_limits(points)?;
        self.with_write_target(|target| {
            points.iter().try_for_each(|point| {
                target.check_required_write(point.dimension())?;
                Self::validate_point_contents(point)
            })
        })
    }

    /// The per-point checks of a graph row carrying a vector: the write rule
    /// ([`QueryVectorTarget::check_write`]: a collection that stores vectors
    /// checks the dimension), then [`Self::validate_point_contents`].
    fn validate_vector_point(point: &Point, target: &QueryVectorTarget<'_>) -> Result<()> {
        target.check_write(point.dimension())?;
        Self::validate_point_contents(point)
    }

    /// What a vector upsert checks once the vector's length passed: finite
    /// dense components and [`Self::validate_sparse_vectors`].
    fn validate_point_contents(point: &Point) -> Result<()> {
        crate::validation::validate_vector_is_finite(&point.vector)?;
        Self::validate_sparse_vectors(point)
    }

    /// Valid sparse index names (they reach the filesystem, see
    /// [`Self::validate_vector_upsert_batch`]), and vectors that have the
    /// form they are stored in (`SparseVector::normal_form`).
    pub(super) fn validate_sparse_vectors(point: &Point) -> Result<()> {
        if let Some(sv_map) = &point.sparse_vectors {
            for (name, vector) in sv_map {
                crate::validation::validate_sparse_index_name(name)?;
                vector.normal_form()?;
            }
        }
        Ok(())
    }

    /// Stores vectors, payloads, and indexes for a batch of points.
    ///
    /// Three-phase pipeline to minimize lock contention and I/O:
    /// 1. Batch storage, whole or not at all ([`Self::write_rows_whole`]):
    ///    the payloads — `beside`'s, rows without a vector, too — then the
    ///    vectors (one fsync each), then the sparse vectors as `absent` says
    ///    ([`Self::write_row_sparse`]), in one hold of the store guards, then
    ///    the BM25 change — all under the
    ///    node locks of the batch's ids, so a delete or another write of one
    ///    of them lands wholly before or after
    /// 2. The histograms ([`Self::apply_payload_histograms`]), then the
    ///    per-point quantization (the secondary, label and range indexes
    ///    follow the payloads under their write guard, in phase 1)
    /// 3. Batch HNSW insert via `bulk_index_or_defer()`
    ///
    /// # Crash Recovery
    ///
    /// A crash between Phase 1 and Phase 3 leaves vectors durably stored but
    /// absent from the HNSW index. On the next `Collection::open()`, gap
    /// detection compares storage IDs against HNSW mappings and re-indexes
    /// any missing vectors. The recovery window is bounded by one batch.
    ///
    /// # Errors
    ///
    /// The refusal of a store or of a sparse WAL: nothing is stored then.
    fn upsert_storage_and_index(
        &self,
        points: &[Point],
        beside: &[Point],
        storage_mode: StorageMode,
        absent: AbsentFields,
    ) -> Result<()> {
        let rows = || points.iter().chain(beside);
        let ids: Vec<u64> = rows().map(|p| p.id).collect();
        let writes = payload_writes(points);
        let nodes = NodeRows::of(beside);
        let sparse = || self.changes_sparse(rows(), absent);
        // Named until the index holds them, or a queue every search reads.
        let storing = self.storage.storing.begin(points.iter().map(|p| p.id));
        // Phase 1.
        let (old_payloads, written) = self.write_rows_whole(&ids, sparse, |stores| {
            let (old_payloads, written) = self.batch_store_all(stores, points, &nodes, || {
                self.write_row_sparse(rows(), absent)
            })?;
            self.apply_payload_text(&writes, &old_payloads, |adds, removes| {
                stores.change_text_index(adds, removes);
            });
            self.change_node_text(stores, &written);
            Ok((old_payloads, written))
        })?;
        #[cfg(test)]
        super::write_hooks::after_row_write();

        // Phase 2 (no lock held).
        self.apply_payload_histograms(&writes, &old_payloads);
        self.finish_node_payloads(&written);
        self.index_written_vectors(points, storage_mode, storing);
        Ok(())
    }

    /// What follows the stores for rows whose vector was written, once their
    /// write released its locks: the quantization of each, then the vector
    /// index. `storing` has named them since before they were stored.
    pub(super) fn index_written_vectors(
        &self,
        points: &[Point],
        storage_mode: StorageMode,
        storing: Storing<'_>,
    ) {
        self.per_point_updates(points, storage_mode);
        let vectors: Vec<(u64, &[f32])> =
            points.iter().map(|p| (p.id, p.vector.as_slice())).collect();
        self.bulk_index_or_defer(&vectors, storing);
    }

    /// Phase 1: stores the batch's payloads — the rows without a vector with
    /// the others' — then its vectors, in one hold of both stores
    /// ([`RowStores::both`]), each paying one barrier, and `sparse` under it.
    /// Of a repeated id only the last occurrence is written. Returns the old
    /// payloads for phase 2, and what `nodes` wrote.
    ///
    /// The two are written one after the other, on this thread: as the halves
    /// of a `rayon::join` they deadlocked the process under concurrent
    /// callers, whose jobs filled the global pool waiting on each other's
    /// guards (`tests/tokio_blocking_lock_contention_repro.rs`).
    fn batch_store_all<'n>(
        &self,
        stores: &RowStores<'_>,
        points: &[Point],
        nodes: &'n NodeRows<'_>,
        sparse: impl FnOnce() -> Result<()>,
    ) -> Result<(Vec<Option<serde_json::Value>>, NodePayloads<'n>)> {
        let last = Self::build_dedup_map(points);
        stores.both(|vectors, payloads| {
            let old_payloads = self.store_row_payloads(points, &last, payloads)?;
            let written = nodes.store(self, &|id| vectors.contains(id), payloads)?;
            #[cfg(test)]
            super::write_hooks::between_row_stores();
            vectors.store_rows(&last_vectors(points, &last))?;
            sparse()?;
            Ok((old_payloads, written))
        })
    }

    /// Builds a last-writer-wins dedup map: `point_id -> index_of_last_occurrence`.
    ///
    /// Issue #425: computed once per batch, for its payloads and its vectors.
    pub(super) fn build_dedup_map(points: &[Point]) -> DedupMap {
        let mut map = HashMap::with_capacity(points.len());
        for (i, p) in points.iter().enumerate() {
            map.insert(p.id, i);
        }
        map
    }

    /// Writes only the last payload per ID to the WAL, then deletes IDs whose
    /// final occurrence has `payload=None`.
    ///
    /// Issue #425: Accepts a pre-computed `dedup_map` instead of building
    /// its own, consolidating the two redundant maps into one.
    fn write_deduped_payloads(
        points: &[Point],
        storage: &mut LogPayloadStorage,
        dedup_map: &DedupMap,
    ) -> Result<()> {
        // Only write the final payload per ID (skip intermediate duplicates)
        let deduped: Vec<(u64, &serde_json::Value)> = points
            .iter()
            .enumerate()
            .filter(|&(i, p)| dedup_map.get(&p.id) == Some(&i) && p.payload.is_some())
            .filter_map(|(_, p)| p.payload.as_ref().map(|pl| (p.id, pl)))
            .collect();
        // Delete IDs whose final occurrence has payload=None.
        let final_deletes: Vec<u64> = points
            .iter()
            .enumerate()
            .filter(|&(i, p)| dedup_map.get(&p.id) == Some(&i) && p.payload.is_none())
            .map(|(_, p)| p.id)
            .collect();
        // One append under one barrier: refused, none of it is stored.
        Ok(storage.write_rows(&deduped, &final_deletes)?)
    }

    /// Phase 2: the per-point work that needs no storage write lock — the PQ
    /// code of each point, in product-quantization mode only, the one mode
    /// with per-upsert quantization work. Its quantizer carries shared
    /// lazy-training state, so points run sequentially under one cache
    /// guard. The secondary, label and range indexes are not phase-2 work:
    /// `store_row_payloads` updates them under the payload lock; nor
    /// is BM25, changed under the row write's locks, or the histograms
    /// ([`Self::apply_payload_histograms`]).
    fn per_point_updates(&self, points: &[Point], storage_mode: StorageMode) {
        if !matches!(storage_mode, StorageMode::ProductQuantization) {
            return;
        }
        let mut pq_guard = super::crud_helpers::pq_cache_guard(self, storage_mode);
        for point in points {
            Self::maybe_quantize(self, point, &mut pq_guard);
        }
    }

    /// Inserts or updates rows by their payloads, by the kind of collection
    /// ([`RowUniverse::of`]):
    ///
    /// - a **metadata** collection writes its rows as [`Self::upsert`] does
    ///   — by the graph rule for rows without a vector (`rows.rs`): a vector
    ///   is refused (`VELES-014`), a row without a payload stores an empty
    ///   one, and its sparse vectors replace the stored ones;
    /// - a **graph** writes them by its rule of [`Self::upsert`]: its checks,
    ///   and a node's embedding kept by a payload write;
    /// - a **vector** collection's rows are its vectors, so this replaces
    ///   the payloads of points it already stores — a payload-less point
    ///   deletes the stored payload, as `upsert` does — and refuses the whole
    ///   batch, before writing anything, when one id stores no vector: a
    ///   payload there would be no row of it. It writes payloads only, so a
    ///   point carrying a vector, dense or sparse, is refused too, the whole
    ///   batch before anything is written — `upsert` writes them. The sparse
    ///   vectors stored stay as they are.
    ///
    /// # Errors
    ///
    /// [`Error::VectorRequired`](crate::Error::VectorRequired) on a vector
    /// collection when an id stores no vector, and
    /// [`Error::VectorNotAllowed`](crate::Error::VectorNotAllowed) when a
    /// point carries a vector, dense or sparse; the runtime limits'
    /// refusals; a vector or an invalid sparse vector on a metadata
    /// collection; a storage failure; or the refusal of [`Self::upsert`] on
    /// a graph.
    pub fn upsert_metadata(&self, points: impl IntoIterator<Item = Point>) -> Result<()> {
        let points: Vec<Point> = points.into_iter().collect();
        self.run_write(|| match self.row_universe() {
            RowUniverse::StoredNodes => self.upsert_rows(points, AbsentFields::Replace),
            RowUniverse::Payloads => self.upsert_payload_rows(points, AbsentFields::Replace),
            RowUniverse::Vectors => self.upsert_vector_row_payloads(&points),
        })
    }

    /// [`Self::upsert_metadata`] on a metadata collection — the storage entry
    /// of its `upsert`: the checks its rows run on every write path (a
    /// vector refused, [`Self::validate_payload_rows`]; their sparse vectors
    /// and the runtime limits), then the rows written by the graph rule
    /// under `absent` — `upsert`'s contract ([`AbsentFields::Replace`]) or
    /// a write-back's.
    fn upsert_payload_rows(
        &self,
        points: Vec<Point>,
        absent: AbsentFields,
    ) -> Result<(Report, ())> {
        self.validate_payload_rows(&points)?;
        self.validate_payload_row_contents(&points)?;
        let count = points.len();
        let (embedded, rows) = split_graph_rows(points, absent);
        debug_assert!(embedded.is_empty(), "a metadata row stores no vector");
        self.write_payload_rows(&rows, absent)?;
        Ok((Report::Upserted(count), ()))
    }

    /// What a metadata collection's rows pass beyond refusing a vector, on
    /// both its write paths: their sparse vectors' checks — the names reach
    /// the filesystem ([`Self::validate_vector_upsert_batch`]) — and the
    /// runtime limits.
    pub(super) fn validate_payload_row_contents(&self, points: &[Point]) -> Result<()> {
        points.iter().try_for_each(Self::validate_sparse_vectors)?;
        self.enforce_upsert_limits(points)
    }

    /// [`Self::upsert_metadata`] on a vector collection: replaces the
    /// payloads of points that store a vector, after refusing a batch that
    /// carries one (it writes none) and the runtime limits.
    ///
    /// A row write ([`Self::write_rows_whole`]) of one store: the batch's payloads
    /// and its BM25 change are made under one hold of `text_wal` and of the
    /// node locks, and the whole batch is refused, before anything is
    /// written, when one id stores no vector — a payload there would be no
    /// row. Every write that may remove a vector takes those locks first, so
    /// that stays true while the payloads are stored. A refused write stored
    /// nothing. No vector guard is held while they are ([`RowStores::payloads`]):
    /// a vector write or a search never waits for this write's store and sync.
    /// The histograms follow once the locks are released.
    fn upsert_vector_row_payloads(&self, points: &[Point]) -> Result<(Report, ())> {
        let name = self.storage.config.read().name.clone();
        let has_sparse = |point: &Point| {
            point
                .sparse_vectors
                .as_ref()
                .is_some_and(|it| !it.is_empty())
        };
        if points
            .iter()
            .any(|it| !it.vector.is_empty() || has_sparse(it))
        {
            return Err(crate::Error::VectorNotAllowed(name));
        }
        self.enforce_upsert_limits(points)?;
        let ids: Vec<u64> = points.iter().map(|p| p.id).collect();
        let writes = payload_writes(points);
        let old_payloads = self.write_rows_whole(
            &ids,
            || false,
            |stores| {
                #[cfg(test)]
                super::write_hooks::after_node_membership();
                let stores_vector = |&id: &u64| self.storage.held_vector_ids.contains(id);
                if !ids.iter().all(stores_vector) {
                    return Err(crate::Error::VectorRequired(name));
                }
                let last = Self::build_dedup_map(points);
                let old_payloads = stores
                    .payloads(|_, storage| self.store_row_payloads(points, &last, storage))?;
                self.apply_payload_text(&writes, &old_payloads, |adds, removes| {
                    stores.change_text_index(adds, removes);
                });
                Ok(old_payloads)
            },
        )?;
        self.apply_payload_histograms(&writes, &old_payloads);
        self.invalidate_stats_and_bump_generation();
        Ok((Report::Upserted(points.len()), ()))
    }

    /// Stores the payloads of `points` in `storage`, the last of each id
    /// (`last`), and brings the secondary, label and range indexes in line
    /// with them, under the caller's guard, so they end up describing what
    /// storage holds; returns each point's pre-batch payload
    /// ([`old_payloads`]). A point without a payload deletes the stored one. A
    /// refused write leaves the indexes as they are.
    ///
    /// LOCK ORDER: payload_storage(3, held by the caller) → as
    /// [`Self::index_payload_writes`].
    fn store_row_payloads(
        &self,
        points: &[Point],
        last: &DedupMap,
        storage: &mut LogPayloadStorage,
    ) -> Result<Vec<Option<serde_json::Value>>> {
        // Bug #46: only the first occurrence of an id reads its pre-batch
        // payload; a repeat gets `None`, so the histograms decrement it
        // once and the indexes resolve it to the batch's own previous
        // occurrence (`payload_changes`).
        let old_payloads = old_payloads(points.iter().map(|p| p.id), storage)?;
        Self::write_deduped_payloads(points, storage, last)?;
        self.index_payload_writes(
            points.iter().map(|p| (p.id, p.payload.as_ref())),
            &old_payloads,
        );
        Ok(old_payloads)
    }
}

/// The vector of the last occurrence (`last`) of each id of `points`.
fn last_vectors<'p>(points: &'p [Point], last: &DedupMap) -> Vec<(u64, &'p [f32])> {
    let is_last = |&(i, p): &(usize, &Point)| last.get(&p.id) == Some(&i);
    let rows = points.iter().enumerate().filter(is_last);
    rows.map(|(_, p)| (p.id, p.vector.as_slice())).collect()
}

/// Each point's `(id, payload)` write, in batch order: `None` where the
/// point carries no payload, which deletes the stored one.
pub(super) fn payload_writes(points: &[Point]) -> Vec<(u64, Option<&serde_json::Value>)> {
    points.iter().map(|p| (p.id, p.payload.as_ref())).collect()
}
