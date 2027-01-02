//! Collection flush and durability methods.
//!
//! Extracted from `lifecycle.rs` to reduce NLOC. Contains:
//! - `flush` — fast durability (WAL + mmap, deferred HNSW save)
//! - `flush_full` — full durability including HNSW save
//! - Delta/deferred buffer draining into HNSW
//! - Secondary index and sparse index persistence

use std::sync::Arc;

use super::run_to_end::RunToEnd;
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::storage::presence::{is_there, len_of};
use crate::storage::{PayloadStorage, VectorStorage};

/// The operation a flush's steps are logged under ([`RunToEnd`]): each
/// runs whatever an earlier one did, and the flush returns the first error
/// once all have run — a flush is how a collection reaches disk, on
/// shutdown the last chance to.
const FLUSH: &str = "flush";

impl Collection {
    /// Issue #423 Component 3: Threshold for periodic HNSW save in `flush()`.
    ///
    /// When `inserts_since_last_hnsw_save` exceeds this value, `flush()`
    /// saves the HNSW graph as a safety measure to limit recovery time.
    const HNSW_SAVE_THRESHOLD: u64 = 10_000;

    /// Fast durability flush — persists WAL + mmap but defers HNSW save.
    ///
    /// Issue #423 Component 3: `index.save()` is skipped unless the insert
    /// counter exceeds [`Self::HNSW_SAVE_THRESHOLD`]. Gap recovery on
    /// `Collection::open()` handles missing/stale HNSW data.
    ///
    /// Use [`flush_full()`](Self::flush_full) for shutdown or compaction.
    ///
    /// Every step runs, whatever an earlier one did; the first error is
    /// returned once they all have. Ids the async index builder could not
    /// index stay queued, and searchable, for the next flush: they are
    /// logged, and do not fail it.
    ///
    /// # Errors
    ///
    /// Returns the first error a step returned: a storage write, a link the
    /// async index builder could not make, an index save. Through a handle
    /// whose collection was dropped since it was opened, nothing is
    /// written: [`Error::CollectionDropped`] says so.
    pub fn flush(&self) -> Result<()> {
        let _alive = self.alive()?;
        let mut steps = RunToEnd::new(FLUSH);
        steps.run("config", self.save_config());
        // Issue #423: vector_storage.flush() is now a fast path (WAL + mmap
        // only, no vectors.idx serialization). The WAL provides crash recovery
        // even with a stale index file.
        let vectors = self.storage.vector_storage.write().flush();
        steps.run("vector storage", vectors.map_err(Error::from));
        let payloads = self.storage.payload_storage.write().flush();
        steps.run("payload storage", payloads.map_err(Error::from));
        // Drain deferred indexer into HNSW (position 11). vector_storage(2)
        // and payload_storage(3) are both released above.
        self.drain_deferred_into_index();
        // Drain async index builder buffer (V2 bulk insert path) into HNSW.
        // Without this, sub-threshold batches from upsert_bulk would stay out
        // of the graph, scored exactly on every search, until the buffer
        // reaches merge_threshold.
        if steps.run("async index builder", self.drain_async_index_builder()) {
            // Issue #423 Component 3: Save HNSW only when insert threshold
            // exceeded. Otherwise defer to flush_full() (shutdown/compaction).
            steps.run("HNSW index", self.save_hnsw_if_threshold_exceeded());
        }
        steps.run("secondary indexes", self.flush_secondary_indexes());
        steps.run("sparse indexes", self.flush_sparse_indexes());
        steps.finish()
    }

    /// Full durability flush including HNSW save and `vectors.idx`.
    ///
    /// Issue #423: This is equivalent to the pre-#423 `flush()` behavior.
    /// Use on graceful shutdown or before compaction to ensure the HNSW
    /// graph and vector index file are up-to-date, avoiding gap recovery
    /// and WAL replay on the next startup.
    ///
    /// Every step runs, whatever an earlier one did, as in
    /// [`flush`](Self::flush): the HNSW save, the quantizers and the sparse,
    /// BM25 and secondary indexes reach disk even when one of them, or the
    /// builder's drain, fails. Only `vectors.idx` waits on the vector storage
    /// flush: written after a failed one, it would record offsets over data
    /// that never reached disk, and the next open would refuse it before
    /// replaying the WAL. An HNSW index saved then is reconciled by the open's
    /// orphan pass.
    ///
    /// # Errors
    ///
    /// Returns the first error a step returned;
    /// [`Error::CollectionDropped`], with nothing written, through a handle
    /// whose collection was dropped since it was opened.
    pub fn flush_full(&self) -> Result<()> {
        let _alive = self.alive()?;
        let mut steps = RunToEnd::new(FLUSH);
        let vectors_durable = self.flush_core_storage(&mut steps);
        self.flush_derived_indexes(&mut steps);
        // Write the deferred vectors.idx AFTER all other flush steps, and only
        // over vectors that reached disk (`MmapStorage::flush_full`).
        if vectors_durable {
            let index_file = self.storage.vector_storage.read().flush_index();
            steps.run("vectors.idx", index_file.map_err(Error::from));
        }
        steps.finish()
    }

    /// Flushes config + vector/payload storage + drains + HNSW save, and
    /// returns whether the vector storage flush succeeded.
    ///
    /// Extracted from `flush_full` to keep its CC under the Codacy limit
    /// after adding the BM25 snapshot/WAL step (#389).
    fn flush_core_storage(&self, steps: &mut RunToEnd) -> bool {
        steps.run("config", self.save_config());
        let vectors = self.storage.vector_storage.write().flush();
        #[cfg(test)]
        let vectors = flush_hooks::vector_flush(vectors);
        let vectors_durable = steps.run("vector storage", vectors.map_err(Error::from));
        let payloads = self.storage.payload_storage.write().flush();
        steps.run("payload storage", payloads.map_err(Error::from));
        self.drain_deferred_into_index();
        // A drain whose link failed leaves placed ids mapped to nodes the
        // graph has not linked: a save now would persist those mappings, and
        // recovery, which re-indexes only unmapped ids, would leave the
        // points unreachable (#2246). The save waits for a drain that links.
        if steps.run("async index builder", self.drain_async_index_builder()) {
            // Always save HNSW on full flush and reset the counter.
            steps.run("HNSW index", self.save_hnsw());
        }
        steps.run("PQ codebook", self.flush_pq_codebook());
        steps.run("RaBitQ quantizer", self.flush_rabitq_quantizer());
        steps.run("SQ8 quantizer", self.flush_sq8_quantizer());
        vectors_durable
    }

    /// Persists all derived indexes (secondary, sparse, BM25) in order.
    ///
    /// BM25 (issue #389) is ordered AFTER sparse so the collection-level
    /// flush semantics remain "durable → truncate WAL" uniformly for both.
    fn flush_derived_indexes(&self, steps: &mut RunToEnd) {
        steps.run("secondary indexes", self.flush_secondary_indexes());
        steps.run("sparse indexes", self.flush_sparse_indexes());
        steps.run("BM25 index", self.flush_bm25_index());
    }

    /// Persists the BM25 index as an atomic snapshot and truncates its
    /// WAL on success (issue #389). The snapshot is followed by the coverage
    /// marker that vouches for it (`bm25_coverage.rs`).
    ///
    /// No BM25 change is lost to the truncate. Every change holds `text_wal`
    /// shared from its WAL append through its in-memory apply
    /// ([`Self::change_text_index`]), and this holds it exclusively from the
    /// serialization through the truncate, so a change lands wholly before
    /// the snapshot — which then holds it — or wholly after the truncate, in
    /// the WAL the next open replays. Without the guard a change appended
    /// before the truncate and applied after the serialization was in
    /// neither.
    ///
    /// A delete takes `text_wal` before its node locks and storage guards,
    /// so one waiting for this guard holds none of them: no read or write of
    /// another id queues behind the snapshot's serialization and sync.
    ///
    /// The marker records the payload log position read under the exclusive
    /// guard. Every write of a payload holds `text_wal` shared from before
    /// it appends to the log until its BM25 change is made or, refused, until
    /// its records are off the log again: so no write is between the two
    /// here, and no cut takes the log back behind the position. A payload
    /// stored before it has its change in the snapshot, and one stored after
    /// it is indexed again on open.
    ///
    /// Skipped entirely when the index is empty: no snapshot file is
    /// created, so a pre-existing (non-BM25) collection reopened by
    /// newer code does not gain a spurious empty snapshot.
    ///
    /// LOCK ORDER: text_wal(1a, exclusive) → payload_storage(3, read), released.
    pub(super) fn flush_bm25_index(&self) -> Result<()> {
        if self.storage.text_index.is_empty() {
            return Ok(());
        }
        let path = &self.storage.path;
        // Held through the truncate: that is its whole point.
        let snapshot = self.storage.text_wal.write();
        let payloads_from = self.storage.payload_storage.read().wal_position();
        Self::save_covered_bm25(path, &self.storage.text_index, payloads_from)?;
        let wal_path = crate::index::bm25_persistence_wal::wal_path_for_bm25(&self.storage.path);
        crate::index::bm25_persistence_wal::wal_truncate(&mut snapshot.lock(), &wal_path)?;
        Ok(())
    }

    /// Persists the lazy-trained PQ codebook to `codebook.pq` on every full flush.
    ///
    /// No-op when no PQ quantizer has been trained yet. The codebook is also
    /// saved by the explicit `TRAIN QUANTIZER` path (`database/training.rs`),
    /// so this covers the lazy-training case to prevent codebook loss on restart.
    // The read guard spans the codebook write because `pq` borrows out of
    // it, and `pq_quantizer` holds a `ProductQuantizer` by value rather
    // than behind an `Arc` -- releasing the guard first would
    // mean deep-copying a codebook just to avoid a read lock over I/O. The
    // write happens on flush only, and a read guard excludes no other reader.
    #[expect(clippy::significant_drop_tightening)]
    #[cfg(feature = "persistence")]
    fn flush_pq_codebook(&self) -> Result<()> {
        let guard = self.storage.pq_quantizer.read();
        let Some(ref pq) = *guard else {
            return Ok(());
        };
        pq.save_codebook(&self.storage.path)?;
        Ok(())
    }

    #[cfg(not(feature = "persistence"))]
    fn flush_pq_codebook(&self) -> Result<()> {
        Ok(())
    }

    /// Persists the lazily-trained `RaBitQ` quantizer to `rabitq.idx` on every
    /// full flush (parity with [`Self::flush_pq_codebook`]).
    ///
    /// No-op when the backend is not `RaBitQ` or no quantizer is trained yet.
    /// The artifact is also saved by the explicit `TRAIN QUANTIZER` path
    /// (`database/training.rs`); this covers the lazy-training case so the
    /// quantizer survives a restart instead of silently degrading to f32.
    #[cfg(feature = "persistence")]
    fn flush_rabitq_quantizer(&self) -> Result<()> {
        let Some(rabitq) = self.storage.index.rabitq_quantizer() else {
            return Ok(());
        };
        rabitq.save(&self.storage.path)?;
        Ok(())
    }

    #[cfg(not(feature = "persistence"))]
    fn flush_rabitq_quantizer(&self) -> Result<()> {
        Ok(())
    }

    /// Persists the lazily-trained SQ8 quantizer to `sq8.idx` on every full
    /// flush (parity with [`Self::flush_rabitq_quantizer`]).
    ///
    /// No-op when the backend is not SQ8 or no quantizer is trained yet.
    #[cfg(feature = "persistence")]
    fn flush_sq8_quantizer(&self) -> Result<()> {
        let Some(quantizer) = self.storage.index.sq8_quantizer() else {
            return Ok(());
        };
        quantizer.save(&self.storage.path)?;
        Ok(())
    }

    #[cfg(not(feature = "persistence"))]
    fn flush_sq8_quantizer(&self) -> Result<()> {
        Ok(())
    }

    /// Saves HNSW to disk only when the insert counter exceeds the threshold.
    ///
    /// Issue #423 Component 3: periodic safety save to limit crash recovery
    /// time for high-throughput workloads.
    fn save_hnsw_if_threshold_exceeded(&self) -> Result<()> {
        let count = self
            .generations
            .inserts_since_last_hnsw_save
            .load(std::sync::atomic::Ordering::Relaxed);
        if count > Self::HNSW_SAVE_THRESHOLD {
            self.save_hnsw()?;
        }
        Ok(())
    }

    /// Saves the HNSW index in the collection's directory, which is not made
    /// again if it is gone, and resets the insert counter.
    ///
    /// LOCK ORDER: `vector_storage`(2, read), released; then the index
    /// saves(0c), held as in [`Self::save_changed_hnsw`].
    pub(super) fn save_hnsw(&self) -> Result<()> {
        self.save_changed_hnsw(|| Ok(()))
    }

    /// Runs `change`, which may change the index's files, then saves the
    /// index: the one way a collection that is open does either.
    ///
    /// A save beside a write may hold a vector that is not the stored one,
    /// of a row the vector log stops naming; and until the last file is
    /// written, they do not go together. So the next open is asked to compare
    /// every row (`storage::index_recheck`) before, and no longer once a save
    /// is done that no write ran beside.
    ///
    /// LOCK ORDER: `vector_storage`(2, read), released; then the index
    /// saves(0c) → as [`Self::all_indexed`], released → the HNSW index
    /// (internal). Never its maintenance lock, which a vacuum holds
    /// throughout: a `change` that needs it has it already.
    pub(super) fn save_changed_hnsw(&self, change: impl FnOnce() -> Result<()>) -> Result<()> {
        let recheck = Arc::clone(self.storage.vector_storage.read().recheck());
        let save = recheck.begin_save()?;
        change()?;
        let idle = self.all_indexed();
        self.storage.index.save_in(&self.storage.path)?;
        if idle.is_some_and(|idle| self.storage.storing.idle_since(idle)) {
            save.holds_what_is_stored();
        }
        drop(save);
        self.generations
            .inserts_since_last_hnsw_save
            .store(0, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Indexes what the deferred indexer holds (if configured).
    #[cfg(feature = "persistence")]
    fn drain_deferred_into_index(&self) {
        if let Some(di) = self.streaming.deferred_indexer.load().as_ref() {
            self.merge_deferred_batch(di);
        }
    }

    /// No-op stub when persistence is disabled.
    #[cfg(not(feature = "persistence"))]
    fn drain_deferred_into_index(&self) {}

    /// Drains the async index builder buffer into the HNSW index.
    ///
    /// Links sub-threshold batches from the V2 `upsert_bulk` path into
    /// HNSW. Search finds them before this too, but by scoring every one
    /// the builder holds on each query (`collection/search/pending.rs`);
    /// once linked, a graph walk reaches them, and a save persists a graph
    /// that has them.
    ///
    /// No-op when the async index builder is not configured. Ids the drain
    /// could not index stay queued, and searchable, for the next one: the
    /// builder logs a warning counting them, and the drain succeeds.
    ///
    /// # Errors
    ///
    /// Returns an error if the builder could not link the ids its direct
    /// writer placed; they stay queued too.
    pub(super) fn drain_async_index_builder(&self) -> Result<()> {
        if let Some(aib) = self.streaming.async_index_builder.load().as_ref() {
            let outcome = aib.flush_sync(&self.storage.index, &|ids| self.index_current(ids))?;
            if outcome.indexed > 0 {
                tracing::debug!(
                    "flush: drained {} vectors from async index builder",
                    outcome.indexed
                );
            }
        }
        Ok(())
    }

    /// Persists property index, range index, and edge store (EPIC-009 US-005).
    ///
    /// Each artifact rewrites only when something changed since the last
    /// flush: the pre-fix shape rewrote all three files on EVERY `flush()`
    /// call — O(total edges + total postings) per batch, not O(batch).
    /// Property/range use dirty flags set at their mutation (DDL) sites; the
    /// edge snapshot keys off the edge WAL, which every mutation appends to
    /// before applying and which the snapshot itself truncates — an empty
    /// WAL therefore proves the store equals the last snapshot.
    fn flush_secondary_indexes(&self) -> Result<()> {
        use std::sync::atomic::Ordering;

        if self
            .graph
            .property_index_dirty
            .swap(false, Ordering::AcqRel)
        {
            let property_index_path = self.storage.path.join("property_index.bin");
            // Bound: the `if let` would keep the index read guard alive for the
            // whole expression, blocking writers for the duration of a disk write.
            let saved = self
                .graph
                .property_index
                .read()
                .save_to_file(&property_index_path);
            if let Err(e) = saved {
                // Re-mark so the next flush retries the write.
                self.graph
                    .property_index_dirty
                    .store(true, Ordering::Release);
                return Err(e.into());
            }
        }

        if self.graph.range_index_dirty.swap(false, Ordering::AcqRel) {
            let range_index_path = self.storage.path.join("range_index.bin");
            // Bound for the same reason as `property_index` above.
            let saved = self
                .graph
                .range_index
                .read()
                .save_to_file(&range_index_path);
            if let Err(e) = saved {
                self.graph.range_index_dirty.store(true, Ordering::Release);
                return Err(e.into());
            }
        }

        // Save the EdgeStore snapshot for ANY collection that uses the graph
        // dimension (edges now WAL-persist on every collection type, so the
        // snapshot + truncate compaction must follow them — otherwise the
        // edge WAL grows without bound and a torn tail never heals). The
        // `edge_store.bin exists` arm keeps persisting deletions down to an
        // empty store.
        self.flush_edge_store()
    }

    /// Writes the edge snapshot when the edge WAL holds a change, and drops
    /// from the WAL the entries the snapshot holds.
    ///
    /// The store is copied, and the length of the WAL's acknowledged
    /// entries read, under the edge WAL's append lock: every change of the
    /// store's edges holds that lock across its WAL append and its apply,
    /// so the copy holds exactly the entries before that length. The
    /// snapshot is written and fsynced with the lock released — an edge
    /// change waits for the in-memory copy, not for the write — and the lock
    /// is taken again only to drop those entries, keeping the ones appended
    /// since (`edge_wal::wal_keep_after`): a change acknowledged while the
    /// snapshot was written is in the WAL the next open replays. A stop
    /// between the snapshot and the drop leaves the whole WAL to replay over
    /// the snapshot, which an edge replay applies idempotently
    /// (`edge_wal::wal_replay`).
    ///
    /// The flush claims `edge_snapshot` throughout, so two flushes never
    /// interleave; one that finds it claimed leaves the snapshot to the
    /// other ([`SnapshotClaim`]).
    ///
    /// LOCK ORDER: edge_wal_lock(3b), released, then taken again; the edge
    /// store's own locks under it, as every edge change takes them.
    fn flush_edge_store(&self) -> Result<()> {
        let Some(_claim) = SnapshotClaim::take(&self.graph.edge_snapshot) else {
            return Ok(());
        };
        let Some((snapshot, covered)) = self.capture_edge_snapshot()? else {
            return Ok(());
        };
        snapshot.save_to_file(&self.storage.path.join("edge_store.bin"))?;
        #[cfg(test)]
        flush_hooks::edge_snapshot_saved();
        let wal_path = crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path);
        crate::collection::graph::edge_wal::wal_keep_after(
            &mut self.graph.edge_wal_lock.lock(),
            &wal_path,
            covered,
        )?;
        // Rebuild CSR read snapshot after flush so that subsequent reads
        // benefit from zero-copy neighbor lookups (EPIC-020 US-004).
        self.graph.edge_store.build_read_snapshot();
        Ok(())
    }

    /// The edge store's copy and the length of the edge WAL's acknowledged
    /// entries the copy holds, both read under the WAL's append lock; `None`
    /// when no snapshot is needed: a collection that never had an edge, or
    /// a snapshot beside an empty WAL — every edge change WAL-appends
    /// before applying and the WAL is cut only behind a durable snapshot,
    /// so the snapshot then holds every edge.
    ///
    /// LOCK ORDER: edge_wal_lock(3b) → the edge store's own locks.
    fn capture_edge_snapshot(&self) -> Result<Option<(crate::collection::graph::EdgeStore, u64)>> {
        let snapshot_exists = is_there(&self.storage.path.join("edge_store.bin"))?;
        let wal_path = crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path);
        let edge_changes = self.graph.edge_wal_lock.lock();
        if self.graph.edge_store.is_empty() && !snapshot_exists {
            return Ok(None);
        }
        let wal_holds_bytes = len_of(&wal_path)?.is_some_and(|len| len > 0);
        if snapshot_exists && !wal_holds_bytes {
            return Ok(None);
        }
        let covered = edge_changes.acknowledged_len(&wal_path, "Edge WAL")?;
        let snapshot = self.graph.edge_store.to_merged_edge_store();
        drop(edge_changes);
        Ok(Some((snapshot, covered)))
    }

    /// Compacts to disk every named sparse index whose WAL holds a change
    /// (EPIC-062 / SPARSE-04), one after the other ([`Self::compact_sparse_index`]).
    /// The flush claims `sparse_snapshot` throughout, so two flushes never
    /// interleave; one that finds it claimed leaves the compaction to the
    /// other ([`SnapshotClaim`]).
    fn flush_sparse_indexes(&self) -> Result<()> {
        let Some(_claim) = SnapshotClaim::take(&self.query.sparse_snapshot) else {
            return Ok(());
        };
        let names: Vec<String> = self.query.sparse_indexes.read().keys().cloned().collect();
        for name in names {
            // WAL-before-apply means a clean index (empty WAL + published
            // snapshot) is byte-equal to its snapshot: skip the full
            // postings rewrite the unconditional compaction paid per flush.
            if crate::index::sparse::persistence::needs_compaction(&self.storage.path, &name) {
                self.compact_sparse_index(&name)?;
            }
        }
        Ok(())
    }

    /// Compacts the sparse index `name`: copies it, and reads the point of
    /// its WAL the copy holds the entries up to, under `sparse_indexes`
    /// held exclusively and the sparse WAL's append lock — every change
    /// holds both across its WAL append and its apply, so the copy holds
    /// exactly the entries before that point; writes and publishes the
    /// snapshot with both released — a sparse change or a delete waits for
    /// the in-memory copy, not for the write and its fsyncs; then takes
    /// them again only to rewrite the WAL behind the snapshot, keeping the
    /// entries appended since. The manifest records the point, so an open
    /// before the rewrite replays the WAL from there
    /// (`index::sparse::persistence`, STORAGE_FORMAT).
    ///
    /// LOCK ORDER: sparse_indexes(9, exclusive) → sparse_wal(9a), released;
    /// then taken again.
    fn compact_sparse_index(&self, name: &str) -> Result<()> {
        use crate::index::sparse::persistence;
        let Some(captured) = self.capture_sparse_index(name)? else {
            return Ok(());
        };
        let generation = persistence::write_captured(&self.storage.path, &captured)?;
        #[cfg(test)]
        flush_hooks::sparse_snapshot_published();
        let _indexes = self.query.sparse_indexes.write();
        let mut tail = self.query.sparse_wal.lock();
        persistence::keep_wal_after(&mut tail, &self.storage.path, &captured, generation)
    }

    /// The copy of the sparse index `name` a compaction writes, with the
    /// point of its WAL it holds the entries up to, taken under
    /// `sparse_indexes` held exclusively and the sparse WAL's append lock;
    /// `None` when there is no such index.
    ///
    /// LOCK ORDER: sparse_indexes(9, exclusive) → sparse_wal(9a).
    fn capture_sparse_index(
        &self,
        name: &str,
    ) -> Result<Option<crate::index::sparse::persistence::CapturedSnapshot>> {
        let indexes = self.query.sparse_indexes.write();
        let mut tail = self.query.sparse_wal.lock();
        indexes
            .get(name)
            .map(|index| {
                crate::index::sparse::persistence::capture_named(
                    &mut tail,
                    &self.storage.path,
                    name,
                    index,
                )
            })
            .transpose()
    }
}

// ---------------------------------------------------------------------------
// Config persistence (extracted from lifecycle.rs)
// ---------------------------------------------------------------------------
impl Collection {
    /// Saves the collection configuration to disk.
    ///
    /// Replaced whole, one save at a time ([`ConfigFile`](super::config_file)).
    ///
    /// Under the `test-fault-injection` cargo feature, checks a
    /// process-wide flag first and returns a synthetic `Error::Io`
    /// without touching the file system. This seam lets downstream
    /// crates (velesdb-server tests in particular) refuse a create or
    /// a change of the config without needing a real disk-full or
    /// permission error. The check is a single
    /// atomic load and is optimised out entirely when the feature
    /// is disabled.
    pub(crate) fn save_config(&self) -> Result<()> {
        self.change_config(|_| {})
    }

    /// Makes `change` to the configuration: saved, then in force. One that
    /// cannot be saved is not made, and neither a reader nor another save
    /// sees it before.
    ///
    /// # Errors
    ///
    /// As [`Self::save_config`].
    pub(crate) fn change_config(
        &self,
        change: impl Fn(&mut crate::collection::CollectionConfig),
    ) -> Result<()> {
        let _alive = self.alive()?;
        #[cfg(feature = "test-fault-injection")]
        {
            if crate::fault_injection::should_fail_save_config() {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "fault-injected save_config failure (test-fault-injection feature)",
                )));
            }
        }

        // `config()` carries the live size as `point_count`, and releases the
        // config lock before the disk I/O, which ends in two fsyncs.
        let changed = || {
            let mut config = self.config();
            change(&mut config);
            config
        };
        self.storage
            .config_file
            .save(changed, || change(&mut self.storage.config.write()))
    }

    /// Vacuums the HNSW index of this collection, rebuilding the
    /// graph from the current vector storage and reclaiming memory
    /// occupied by tombstoned entries. Returns how many vectors the new
    /// graph holds.
    ///
    /// This is the collection-level wrapper around
    /// [`HnswIndex::vacuum`](crate::index::HnswIndex::vacuum) used by the server admin endpoint
    /// `POST /collections/{name}/index/rebuild` (finding F-21).
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying HNSW vacuum fails (for
    /// instance, when the index's exact-distance features are off).
    pub(crate) fn vacuum_hnsw_index(&self) -> Result<usize> {
        let _alive = self.alive()?;
        self.storage
            .index
            .vacuum()
            .map_err(|e| Error::Index(format!("HNSW vacuum failed: {e}")))
    }

    /// Compacts the vector storage, rewriting active vectors into a
    /// contiguous layout and reclaiming disk space from deleted entries.
    ///
    /// Returns the number of bytes reclaimed.
    ///
    /// # Errors
    ///
    /// Returns an error if the compaction I/O fails.
    pub(crate) fn compact_vector_storage(&self) -> Result<usize> {
        let _alive = self.alive()?;
        let reclaimed = self
            .storage
            .vector_storage
            .write()
            .compact()
            .map_err(|e| Error::Storage(format!("storage compaction failed: {e}")))?;
        // Compaction empties the vector log, which no longer names the rows
        // written since the last save of the index. It asked the next open to
        // compare every row (`storage::index_recheck`), which this save
        // withdraws unless a write runs beside it.
        //
        // Drained first, as `flush` does: the async builder may still hold
        // vectors whose mappings are already registered, and a save now would
        // persist those mappings for ids the graph has never seen. Recovery
        // re-indexes only unmapped ids, so after a crash they would stay
        // stored and unreachable by graph search (#2246).
        self.drain_async_index_builder()?;
        self.save_hnsw()?;
        Ok(reclaimed)
    }
}

/// A flush's claim on the snapshot of an index whose WAL holds every
/// acknowledged change durably — the edge store's, a sparse index's — for
/// as long as it lives: from the copy of the index to the drop of the WAL
/// entries the snapshot holds. A flush that finds the claim taken leaves
/// the snapshot to the one holding it, which nothing it acknowledged
/// depends on: the snapshot only shortens the WAL a later open replays.
/// A flag, not a lock, so nothing waits on it.
struct SnapshotClaim<'a>(&'a std::sync::atomic::AtomicBool);

impl<'a> SnapshotClaim<'a> {
    /// Claims `flag`, or `None` when another flush holds it.
    fn take(flag: &'a std::sync::atomic::AtomicBool) -> Option<Self> {
        use std::sync::atomic::Ordering;
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for SnapshotClaim<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// A test's hook into a flush's vector storage step.
#[cfg(test)]
#[path = "flush_hooks.rs"]
pub(crate) mod flush_hooks;
