//! Bulk CRUD operations for Collection (`upsert_bulk`).
//!
//! Extracted from `crud.rs` (Issue #425) to keep each file under 500 NLOC.
//! These methods are optimized for high-throughput import: one durability barrier per store per batch.
//! Raw import path (`upsert_bulk_from_raw`) is in `bulk_import.rs`.
//!
//! When `async_index_builder` is configured, `upsert_bulk` uses an optimized
//! V2 path: `DirectVectorWriter` places each vector in the graph's
//! `ContiguousVectors`, and `AsyncIndexBuilder` defers linking it into the
//! graph for higher throughput. Until it is linked, every vector search finds
//! the point among the builder's pending ids, scored on what storage holds
//! for it (`collection/search/pending.rs`).

use super::row_reads::old_payloads;
use super::rows::{split_graph_rows, AbsentFields, NodeRows};
use super::size::{RowStores, StoreEffect};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::Result;
use crate::index::hnsw::direct_writer::DirectVectorWriter;
use crate::point::Point;

use std::collections::BTreeMap;

/// The sparse vectors of a bulk write, by index name
/// ([`Collection::collect_sparse_batch`]).
pub(super) type SparseBatch = BTreeMap<String, Vec<(u64, crate::index::sparse::SparseVector)>>;

/// The `(id, payload stored)` writes of the stored bulk `entries`, as the
/// payload effects take them: a bulk point without a payload is no entry —
/// it keeps its payload, its histogram values and its BM25 document.
fn stored_writes<'e>(
    entries: &[(u64, &'e serde_json::Value)],
) -> Vec<(u64, Option<&'e serde_json::Value>)> {
    entries
        .iter()
        .map(|&(id, payload)| (id, Some(payload)))
        .collect()
}

impl Collection {
    /// Bulk insert optimized for high-throughput import.
    ///
    /// # Performance
    ///
    /// This method is optimized for bulk loading:
    /// - Uses parallel HNSW insertion (rayon)
    /// - Payload then vector I/O, each with one durability barrier per batch
    /// - Single flush at the end (not per-point)
    /// - No HNSW index save (deferred for performance)
    /// - Faster than the previous sequential approach on large batches (5000+)
    ///
    /// Each kind of collection writes its rows by the rule [`Self::upsert`]
    /// writes them by ([`RowUniverse::of`]): a graph by the graph rule
    /// (`rows.rs`), a row without a vector through the node-payload write,
    /// never into the vector store; a metadata collection takes a point with
    /// an empty vector as a payload row by the same rule and refuses a
    /// vector (`VELES-014`). On every kind of collection a bulk point without
    /// a payload leaves the stored one as it is; on a graph or a metadata
    /// collection, where its id stores no row, it creates one with an empty
    /// payload.
    ///
    /// # Errors
    ///
    /// Returns an error if any point fails the checks of the collection's
    /// kind: a mismatched dimension, a vector where none is stored, a graph's
    /// checks; or if a log refuses the batch. Nothing of it is stored then.
    pub fn upsert_bulk(&self, points: &[Point]) -> Result<usize> {
        if points.is_empty() {
            return self.alive().map(|_| 0);
        }
        self.run_write(|| self.upsert_bulk_rows(points))
    }

    /// The write of [`Self::upsert_bulk`].
    fn upsert_bulk_rows(&self, points: &[Point]) -> Result<(Report, usize)> {
        // Parity item E + the checks of each kind run at the cold boundary,
        // before any storage lock / WAL write (shared with `upsert`).
        match self.row_universe() {
            // The graph rule folds a repeated id into one row it owns
            // (`split_graph_rows`), so it takes the batch by value: this
            // borrowed one is copied, once. `upsert_bulk_from_raw` builds
            // its rows owned and hands them over without a copy.
            RowUniverse::StoredNodes => self.upsert_bulk_graph_rows(points.to_vec()),
            RowUniverse::Payloads => self.upsert_bulk_payload_rows(points.to_vec()),
            RowUniverse::Vectors => {
                self.validate_vector_upsert_batch(points)?;
                let count = self.write_bulk_vector_rows(points, &[])?;
                Ok((Report::Upserted(count), count))
            }
        }
    }

    /// [`Self::upsert_bulk`] on a metadata collection: the checks `upsert`
    /// runs on its rows ([`Self::validate_payload_rows`],
    /// [`Self::validate_payload_row_contents`]), then the rows written by the
    /// rule `upsert` writes them by ([`Self::write_payload_rows`]) under the
    /// bulk contract ([`AbsentFields::Keep`]): a row without a payload keeps
    /// the stored one, or creates an empty one where its id stores no row,
    /// and its sparse vectors are added to the stored ones. A repeated id is
    /// folded first, as on a graph. Returns how many rows wrote something,
    /// the count the observer hears.
    pub(super) fn upsert_bulk_payload_rows(&self, points: Vec<Point>) -> Result<(Report, usize)> {
        self.validate_payload_rows(&points)?;
        self.validate_payload_row_contents(&points)?;
        let (embedded, rows) = split_graph_rows(points, AbsentFields::Keep);
        debug_assert!(embedded.is_empty(), "a metadata row stores no vector");
        let written = self.write_payload_rows(&rows, AbsentFields::Keep)?;
        Ok((Report::Upserted(written), written))
    }

    /// The write of [`Self::upsert_bulk`] for a checked batch whose points
    /// all store a vector, with the graph rows without one written `beside`
    /// them ([`Self::upsert_bulk_graph_rows`]); returns how many it wrote,
    /// and the caller reports the write.
    pub(super) fn write_bulk_vector_rows(
        &self,
        points: &[Point],
        beside: &[Point],
    ) -> Result<usize> {
        let vector_refs: Vec<(u64, &[f32])> =
            points.iter().map(|p| (p.id, p.vector.as_slice())).collect();
        let sparse_batch = Self::collect_sparse_batch(points.iter().chain(beside))?;
        let entries = Self::payload_entries(points);
        let nodes = NodeRows::of(beside);
        // Named until the index holds them, or a queue every search reads.
        let storing = self.storage.storing.begin(points.iter().map(|p| p.id));
        let (created, stored_at) =
            self.store_vectors_and_payloads(&vector_refs, &entries, &sparse_batch, &nodes)?;

        // The V2 fast path writes vectors directly into the graph store and
        // bypasses the quantized backends' insert — on a RaBitQ or SQ8
        // backend that would desynchronize the positional encoding store
        // from the node ids. Quantized collections always take the standard
        // path.
        // Loaded once: the V2 path and its builder are one decision.
        let builder = self
            .streaming
            .async_index_builder
            .load_full()
            .filter(|_| !self.storage.index.is_quantized_backend());
        let indexed = if let Some(aib) = builder {
            self.queue_bulk_rows(&aib, &vector_refs, points);
            points.len()
        } else {
            self.bulk_index_or_defer(&vector_refs)
        };
        self.settle_index(storing, stored_at);
        self.note_written_rows(points, entries.len() == points.len());
        if !beside.is_empty() {
            self.note_written_rows(beside, nodes.carry_payloads());
        }

        // Wave 3 Commit 9 — wire `AutoReindexManager` into the bulk hot
        // path. No-op when no manager is attached; emits a `tracing::info!`
        // event when the attached manager reports divergence. Actual
        // reindex reconstruction is out of scope for runtime-only
        // attachment and is left to the external consumer.
        self.notify_auto_reindex_after_bulk();
        Ok(indexed + nodes.count_written(&created))
    }

    /// The indexing of the V2 path: `DirectVectorWriter` + `AsyncIndexBuilder`.
    ///
    /// Places each vector in `ContiguousVectors` and maps its id there, then
    /// queues the id for the builder to link where it is: each vector is
    /// written once (#2264).
    ///
    /// The points are stored, and searchable through the queue: a slot that
    /// could not be placed or linked is logged, and tried again by the next
    /// flush, which returns the error if it cannot either.
    fn queue_bulk_rows(
        &self,
        aib: &crate::collection::streaming::AsyncIndexBuilder,
        vector_refs: &[(u64, &[f32])],
        points: &[Point],
    ) {
        let (placed, needs_flush) = self.place_and_queue(aib, vector_refs, points);

        // Buffer reached merge_threshold — flush synchronously. The ids the
        // flush keeps, and those of a failed link, stay queued.
        let flushed = needs_flush
            .then(|| aib.flush_sync(&self.storage.index, &|ids| self.index_current(ids)));
        for error in [placed.err(), flushed.and_then(Result::err)]
            .into_iter()
            .flatten()
        {
            tracing::warn!(%error, "bulk write: stored points stay queued for the next flush");
        }

        let count = vector_refs.len();
        // Track inserts for periodic HNSW save (Issue #423 Component 3).
        #[allow(clippy::cast_possible_truncation)]
        self.generations
            .inserts_since_last_hnsw_save
            .fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);

        tracing::debug!(
            "upsert_bulk V2 path: inserted {count} vectors via DirectVectorWriter + AsyncIndexBuilder"
        );
    }

    /// Places each vector in the graph's `ContiguousVectors`, where rerank
    /// and brute force see it at once, and queues its id for the builder to
    /// link that slot; until then every search scores it through the
    /// builder. An index with its exact-distance features off gives the
    /// writer no slot to fill: the builder then places the vectors itself.
    ///
    /// A placement that failed left the arena as it was, and the points are
    /// stored all the same: their ids are queued for the builder to place, and
    /// every search finds them through it.
    ///
    /// Returns the placement's outcome, and whether the builder's queue
    /// reached its merge threshold.
    fn place_and_queue(
        &self,
        aib: &crate::collection::streaming::AsyncIndexBuilder,
        vector_refs: &[(u64, &[f32])],
        points: &[Point],
    ) -> (Result<()>, bool) {
        // A placement moves an id to a node no walk reaches: the builder names
        // the ids from before it until they are queued.
        let _placing = aib.placing(vector_refs.iter().map(|&(id, _)| id));
        let place = || DirectVectorWriter::new(&self.storage.index).write_batch_direct(vector_refs);
        #[cfg(test)]
        let placed = super::write_hooks::placement(place);
        #[cfg(not(test))]
        let placed = place();
        #[cfg(test)]
        super::write_hooks::after_placement();
        let needs_flush = match &placed {
            Ok(Some(_)) => aib.enqueue_placed(vector_refs.iter().map(|&(id, _)| id)),
            Ok(None) | Err(_) => aib.enqueue(points.iter().map(|p| p.id)),
        };
        (placed.map(|_| ()), needs_flush)
    }

    /// Writes payloads, vectors and sparse vectors, each store paying one
    /// durability barrier for the whole batch, then brings every index
    /// derived from the payloads in line with them; returns the ids of the
    /// rows without a vector it created, `nodes` being those written with
    /// the batch, and the vector store's revision once it stored the vectors
    /// ([`Self::settle_index`]). Shared by `upsert_bulk` and `upsert_bulk_from_raw`.
    ///
    /// The batch is stored whole or not at all, by the rule of every row
    /// write ([`Self::write_rows_whole`]), under the node locks of its ids:
    /// a delete or another write of one of them lands wholly before or
    /// after, and no payload is left that no row owns, for a later
    /// payload-less bulk write of the id to bring back.
    ///
    /// The stores run one after the other, on this thread. Each holds its
    /// storage's write guard while it writes, and no job on a rayon pool may
    /// take a collection lock (`docs/CONCURRENCY_MODEL.md`, "Collection
    /// locks and rayon"): they ran as the two halves of a global-pool
    /// `rayon::join` once, the shape `upsert` reverted for deadlocking.
    ///
    /// LOCK ORDER: as [`Self::write_rows`] — text_wal(1a) → node_locks(1c)
    /// → payload_storage(3) → as [`Self::index_payload_writes`], all but the
    /// first two released; vector_storage(2), released; sparse_indexes(9) →
    /// sparse_wal(9a), released; the BM25 index — then, with every one of
    /// them released, stats_io_mutex(12).
    pub(super) fn store_vectors_and_payloads(
        &self,
        vector_refs: &[(u64, &[f32])],
        entries: &[(u64, &serde_json::Value)],
        sparse_batch: &SparseBatch,
        nodes: &NodeRows<'_>,
    ) -> Result<(Vec<u64>, u64)> {
        let ids: Vec<u64> = vector_refs
            .iter()
            .map(|&(id, _)| id)
            .chain(nodes.ids())
            .collect();
        let writes = stored_writes(entries);
        let (old_payloads, written, stored_at) =
            self.write_rows_whole(&ids, !sparse_batch.is_empty(), |stores| {
                let old_payloads = self.store_payload_entries(stores, entries)?;
                let written = nodes.store(self, stores)?;
                #[cfg(test)]
                super::write_hooks::between_row_stores();
                Self::bulk_store_vectors(stores, vector_refs)?;
                self.apply_sparse_batch_bulk(sparse_batch)?;
                self.apply_payload_text(&writes, &old_payloads, |adds, removes| {
                    stores.change_text_index(adds, removes);
                });
                self.change_node_text(stores, &written);
                Ok((old_payloads, written, stores.vectors_stored_at()))
            })?;
        #[cfg(test)]
        super::write_hooks::after_row_write();
        self.apply_payload_histograms(&writes, &old_payloads);
        Ok((self.finish_node_payloads(&written), stored_at))
    }

    /// The `(id, payload)` of every point that carries a payload, in order.
    ///
    /// A bulk point without a payload stores none and leaves the stored one
    /// as it is, so it changes nothing an index derives from payloads.
    fn payload_entries(points: &[Point]) -> Vec<(u64, &serde_json::Value)> {
        points
            .iter()
            .filter_map(|p| p.payload.as_ref().map(|payload| (p.id, payload)))
            .collect()
    }

    /// Collects sparse vectors grouped by index name for batch insert, each
    /// in its normal form, so the WAL and the index hold the same one.
    pub(super) fn collect_sparse_batch<'p>(
        points: impl Iterator<Item = &'p Point>,
    ) -> Result<BTreeMap<String, Vec<(u64, crate::index::sparse::SparseVector)>>> {
        let mut batch: BTreeMap<String, Vec<(u64, crate::index::sparse::SparseVector)>> =
            BTreeMap::new();
        for point in points {
            if let Some(sv_map) = &point.sparse_vectors {
                for (name, sv) in sv_map {
                    let stored = sv.normal_form()?.into_owned();
                    let docs = batch.entry(name.clone()).or_default();
                    docs.push((point.id, stored));
                }
            }
        }
        Ok(batch)
    }

    /// Stores vectors in bulk via batch WAL + mmap write, through `stores`,
    /// moving the collection's size by what it changed
    /// ([`RowStores::vectors`]).
    pub(super) fn bulk_store_vectors(
        stores: &RowStores<'_>,
        vectors: &[(u64, &[f32])],
    ) -> Result<()> {
        let ids: Vec<u64> = vectors.iter().map(|&(id, _)| id).collect();
        stores.vectors(&ids, |storage| Ok(storage.store_rows(vectors)?))
    }

    /// Stores bulk payload entries through `stores` and updates the label
    /// and range indexes, returning each one's pre-batch payload (the first
    /// occurrence of an id gets it, a repeat gets `None`, as
    /// [`old_payloads`] does).
    ///
    /// Shared by `upsert_bulk` and `upsert_bulk_from_raw`. `entries` holds only
    /// the points that carry a payload: one without a payload stores nothing,
    /// so it keeps its payload and every index entry derived from it.
    ///
    /// Uses `LogPayloadStorage::store_batch()` for a single WAL sync instead
    /// of per-point fsync: a batch pays one sync, not one per point.
    ///
    /// One `payload_storage` write guard spans the old-payload read, the write
    /// and the index update, so a concurrent writer cannot store a payload for
    /// these ids in between. Overwritten payloads have their labels and range
    /// entries removed before the new ones are indexed (Issue #486 and its
    /// follow-up: indexing only the incoming payloads left an overwritten
    /// point listed under its old labels too).
    ///
    /// The write moves the collection's size by what it changed
    /// ([`RowStores::payloads`]).
    ///
    /// LOCK ORDER: payload_storage(3) → label_index(7), released →
    /// graph_range_indexes(7).
    pub(super) fn store_payload_entries(
        &self,
        stores: &RowStores<'_>,
        entries: &[(u64, &serde_json::Value)],
    ) -> Result<Vec<Option<serde_json::Value>>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<u64> = entries.iter().map(|&(id, _)| id).collect();
        stores.payloads(&ids, StoreEffect::Stores, |storage| {
            self.store_entries_in(storage, entries)
        })
    }

    /// Stores `entries` in `storage`, under the caller's write guard, and
    /// updates the secondary, label and range indexes; returns each entry's
    /// pre-batch payload ([`Self::store_payload_entries`]).
    fn store_entries_in(
        &self,
        storage: &mut crate::storage::LogPayloadStorage,
        entries: &[(u64, &serde_json::Value)],
    ) -> Result<Vec<Option<serde_json::Value>>> {
        let old_payloads = old_payloads(entries.iter().map(|&(id, _)| id), storage)?;
        // Refused, nothing of the batch is stored: the indexes stay.
        storage.store_batch(entries)?;
        self.index_payload_writes(
            entries.iter().map(|&(id, payload)| (id, Some(payload))),
            &old_payloads,
        );
        Ok(old_payloads)
    }

    /// Applies sparse batch with WAL-before-apply for bulk insert.
    // Exclusive across WAL append and in-memory apply, so compaction cannot
    // snapshot between the two and then discard the record (WAL-before-apply).
    #[expect(clippy::significant_drop_tightening)]
    pub(super) fn apply_sparse_batch_bulk(
        &self,
        sparse_batch: &BTreeMap<String, Vec<(u64, crate::index::sparse::SparseVector)>>,
    ) -> Result<()> {
        if sparse_batch.is_empty() {
            return Ok(());
        }
        // Serialize WAL-before-apply with snapshot commit and WAL reset.
        let mut indexes = self.query.sparse_indexes.write();
        self.sparse_wal_batch().all_or_none(|batch| {
            self.append_sparse_wal_entries(
                batch,
                sparse_batch.iter().flat_map(|(name, docs)| {
                    docs.iter()
                        .map(move |(point_id, sv)| (name.as_str(), *point_id, sv))
                }),
            )
        })?;
        for (name, docs) in sparse_batch {
            let idx = indexes.entry(name.clone()).or_default();
            idx.insert_batch_chunk(docs);
        }
        Ok(())
    }
}
