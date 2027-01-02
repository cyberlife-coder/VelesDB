//! Read and delete operations for Collection.
//!
//! Extracted from `crud.rs` to keep each file under 500 NLOC.
//! - `delete()` — point deletion (vector + metadata paths)
//! - `len()`, `is_empty()`, `all_ids()` — collection-level accessors

use super::crud_indexing::TextWalShared;
use super::row_reads::held_payloads;
use super::run_to_end::RunToEnd;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::error::{Error, Result};
use crate::storage::{LogPayloadStorage, PayloadStorage, VectorStorage};

/// What a delete removes, decided under its locks: the ids, and the payload
/// each holds, `None` for one that holds none.
pub(super) struct Removal {
    pub(super) ids: Vec<u64>,
    pub(super) old_payloads: Vec<Option<serde_json::Value>>,
}

/// The ids a delete removed, and how many of them were rows.
pub(super) struct Removed {
    pub(super) ids: Vec<u64>,
    rows: usize,
}

/// What a delete's guarded part did: what it removed, how many of those ids
/// were rows, and the first error of the steps that ran once rows were
/// removed — the rows are removed either way
/// ([`Collection::unindex_removed_rows`]).
struct Deleted {
    removal: Removal,
    rows: usize,
    unindexed: Result<()>,
}

impl Collection {
    /// Deletes points by their IDs.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete(&self, ids: &[u64]) -> Result<()> {
        self.delete_counted(ids).map(|_| ())
    }

    /// Deletes points by their IDs and returns how many of them were rows.
    ///
    /// An id counts when it was a row of the collection ([`RowUniverse`]):
    /// a vector collection's vector, a metadata collection's payload, a
    /// graph's stored node — the set [`all_ids`](Self::all_ids) lists — so a
    /// missing id counts zero and an id repeated in `ids` counts once. What
    /// a vector collection stores for an id that is no row there — an edge
    /// endpoint's payload (`store_node_payload`), or a payload an earlier
    /// version let `upsert_metadata` store without a vector, with its BM25
    /// document and sparse vectors — is removed with it and not counted.
    /// Every store is cleared of each id, sparse indexes included, on every
    /// kind of collection. The count is taken under the same write locks as
    /// the delete, so two concurrent deletes of one id never both count it.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete_counted(&self, ids: &[u64]) -> Result<usize> {
        self.run_write(|| self.delete_rows(ids))?
    }

    /// The delete of [`Self::delete_counted`]: what to report of it, with
    /// how many of `ids` were rows, or the error of an index that did not
    /// follow the rows removed.
    pub(crate) fn delete_rows(&self, ids: &[u64]) -> Result<(Report, Result<usize>)> {
        let named = |payloads: &LogPayloadStorage| {
            let old_payloads = held_payloads(ids, payloads)?;
            let ids = ids.to_vec();
            Ok(Removal { ids, old_payloads })
        };
        let (report, deleted) = self.delete_decided(ids, named)?;
        Ok((report, deleted.map(|removed| removed.rows)))
    }

    /// Deletes what `decide` gives, in one delete: every one is made here,
    /// whether its ids are named ([`Self::delete_rows`]) or selected by what
    /// their rows hold ([`Self::delete_selected`]). `decide` runs under the
    /// node locks of `ids` and the stores' write guards, and gives some of
    /// `ids`. Returns what to report, with what was removed, or the error of
    /// an index that did not follow.
    pub(super) fn delete_decided(
        &self,
        ids: &[u64],
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Removal>,
    ) -> Result<(Report, Result<Removed>)> {
        let universe = self.row_universe();
        // Taken before any node lock or storage guard: a delete waiting for
        // a BM25 snapshot holds up no read (`text_wal_shared`).
        let text_wal = self.text_wal_shared();
        let deleted = if universe == RowUniverse::Payloads {
            self.delete_metadata_only(ids, decide, &text_wal)?
        } else {
            self.delete_vector_core_stores(ids, universe, decide, &text_wal)?
        };
        drop(text_wal);
        #[cfg(test)]
        super::write_hooks::after_delete_stores();
        let Deleted {
            removal: Removal { ids, old_payloads },
            rows,
            unindexed,
        } = deleted;
        // The rows are gone, and every index followed them, whatever one of
        // them answered (`unindexed`). Everything that follows runs too: a
        // delete that stopped here would leave the rows removed behind
        // caches and statistics that still hold them.
        // The first error is returned once it has all run.
        // Decrement histogram buckets BEFORE cache invalidation.
        self.update_histograms_on_delete(&old_payloads);

        self.storage.payload_mirror.vacuum_if_due();
        self.invalidate_stats_and_bump_generation();
        let report = Report::Deleted(ids.len());
        Ok((report, unindexed.map(|()| Removed { ids, rows })))
    }

    /// Runs `remove_rows` — the removal by the delete's first store — with
    /// the removal of every edge of `ids` around it (issue #900): a node
    /// that is gone has no edge left pointing at it or from it, and a node
    /// that is kept keeps its edges.
    ///
    /// First-class on every collection type: any collection whose edge store
    /// holds edges cascades; empty stores (the common case) run
    /// `remove_rows` after one cheap emptiness check.
    ///
    /// # Whole, in memory and after a reopen
    ///
    /// The removals of the edges of every node of `ids` that has one are
    /// appended to the edge WAL first, as one append — all of it in the WAL
    /// or none of it — and applied to the edge store only once
    /// `remove_rows` succeeded. When the append is refused, `remove_rows`
    /// does not run; when `remove_rows` fails, the append is taken back
    /// off the WAL before the error is returned
    /// (`edge_wal::wal_take_back`). Either way no edge is removed, now or
    /// by the next open's replay. A stop between the append and the rows'
    /// removal leaves the nodes without their edges after the next open,
    /// never an edge without its node; a take-back that cannot cut the WAL
    /// leaves it refusing appends until it is cut
    /// (`docs/CONCURRENCY_MODEL.md`, Accepted limit of a delete's cascade).
    ///
    /// # Under the delete's guards
    ///
    /// The delete calls this with its storage write guards held. An edge
    /// is added under the read guards of both stores (`add_edge`), so none
    /// is added to these ids from here to the end of the delete. Run after
    /// the guards were released, the cascade would also remove the edges
    /// of a node stored again in between — edges added to a node that
    /// exists, and acknowledged.
    ///
    /// # Lock ordering
    ///
    /// vector_storage(2) and payload_storage(3), write-held by the caller
    /// (a metadata collection's delete holds the payload store's alone) →
    /// edge_wal_lock(3b), held from the append through `remove_rows` —
    /// which works on the stores the caller holds and takes no lock of the
    /// collection — to the apply → the edge store's own chain (`edge_ids`
    /// registry → `shards[*]` in ascending order, per
    /// `docs/CONCURRENCY_MODEL.md`). The same order as `add_edge`, which
    /// holds the read guards. Nothing takes a storage guard while it holds
    /// `edge_wal_lock` or a lock of the edge store.
    fn remove_rows_with_edges<T>(
        &self,
        ids: &[u64],
        remove_rows: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        use crate::collection::graph::edge_wal;
        // Cascade whenever edges exist — the graph dimension is first-class
        // on every collection type (agent-memory relations live on vector
        // collections). Empty stores (the common case) skip it.
        if self.graph.edge_store.is_empty() {
            return remove_rows();
        }
        // Which nodes have edges is read under the edge lock, from the
        // shards: no edge change lands between the read and the append.
        let mut wal = self.graph.edge_wal_lock.lock();
        let linked = self.linked_nodes(ids);
        if linked.is_empty() {
            drop(wal);
            return remove_rows();
        }
        let wal_path = edge_wal::wal_path_for_edges(&self.storage.path);
        let start = edge_wal::wal_append_remove_nodes(&mut wal, &wal_path, &linked)?;
        let removed = remove_rows().inspect_err(|_| {
            edge_wal::wal_take_back(&mut wal, &wal_path, start);
        })?;
        for &id in &linked {
            // Both directions: `remove_node_edges` clears outgoing AND
            // incoming edges so no dangling edge references the node.
            self.graph.edge_store.remove_node_edges(id);
        }
        drop(wal);
        // Bump write generation so cached query plans referencing the now
        // removed edges are invalidated on the next query (CACHE-01).
        self.generations
            .write_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(removed)
    }

    /// The ids of `ids` with an edge, in either direction — each once, in
    /// the order given. Read from the edge store's shards, never from a
    /// read snapshot, which can lag a write; under the delete's storage
    /// write guards, so no edge is added to one of them until the delete
    /// ends, and under `edge_wal_lock`, so no edge change lands before the
    /// cascade's append (`remove_rows_with_edges`).
    fn linked_nodes(&self, ids: &[u64]) -> Vec<u64> {
        let mut seen = rustc_hash::FxHashSet::default();
        ids.iter()
            .copied()
            .filter(|&id| seen.insert(id) && self.graph.edge_store.has_stored_edges(id))
            .collect()
    }

    /// Deletes metadata-only points.
    ///
    /// Durability discipline and crash contract are identical to
    /// [`delete_vector_core_stores`](Self::delete_vector_core_stores) minus
    /// the vector store: one WAL barrier for the payload tombstones, one for
    /// the BM25 removes — O(1) fsyncs per batch under the write locks, not
    /// O(N) (finding C3).
    ///
    /// The payload store's removal failing fails the delete with nothing
    /// removed; once it removed the rows, the rest runs to its end
    /// ([`Self::unindex_removed_rows`]).
    ///
    /// The node locks of `ids` are held throughout, as every delete holds
    /// them ([`Self::write_both_stores`]): a row write of one of them, which
    /// holds them from before its stores through its BM25 change
    /// ([`Self::write_rows_whole`]), lands wholly before or after the delete.
    ///
    /// LOCK ORDER: text_wal(1a, shared, held by the caller) →
    /// node_locks(1c) → vector_storage(2) → payload_storage(3) →
    /// edge_wal_lock(3b), released → as [`Self::index_payload_writes`],
    /// released → sparse_indexes(9) → sparse_wal(9a).
    fn delete_metadata_only(
        &self,
        ids: &[u64],
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Removal>,
        text_wal: &TextWalShared<'_>,
    ) -> Result<Deleted> {
        let universe = RowUniverse::Payloads;
        self.write_both_stores(universe, ids, |_, payload_storage| {
            // Old payloads must be read before the tombstones land — they feed
            // the secondary-index, label-index and range-index removals below.
            let removal = decide(payload_storage)?;
            let ids = &removal.ids;
            let rows = count_rows(universe, &removal, |_| false);

            // The first store, with the edges around it
            // (`remove_rows_with_edges`): a failure removed nothing, and is
            // returned.
            self.remove_rows_with_edges(ids, || {
                payload_storage.delete_batch(ids).map_err(Error::from)
            })?;
            let unindexed = self.unindex_removed_rows(&removal, Ok(()), text_wal);
            Ok(Deleted {
                removal,
                rows,
                unindexed,
            })
        })
    }

    /// Removes points from vector/payload storage, HNSW index, caches, and the
    /// label and range indexes, and returns how many ids were `rows`.
    ///
    /// # Durability: one barrier per touched store per batch (finding C3)
    ///
    /// This used to call each store's per-point `delete()` inside the loop,
    /// paying ~3 fsyncs PER POINT (vector WAL + payload WAL + BM25 WAL)
    /// while holding every write lock below — a batch of N points wedged all
    /// concurrent readers/writers of the collection behind ~3N synchronous
    /// fsyncs. Now each store receives the whole batch under a single
    /// durability barrier ([`crate::storage::MmapStorage::delete_batch`],
    /// [`crate::storage::LogPayloadStorage::delete_batch`], BM25
    /// `wal_append_batch`), mirroring the bulk-upsert discipline
    /// (`store_batch` + one sync, #1797): one barrier per touched store per
    /// batch, whatever its size — the edge WAL when an id has edges
    /// ([`Self::remove_rows_with_edges`]), the vector, payload and BM25
    /// WALs, and the WAL of each sparse index — with the rest of the lock
    /// hold being in-memory/mmap work.
    ///
    /// The barriers stay under the locks because the mmap store's hole-punch
    /// is destructive and MUST follow a durable delete frame (#898) — but
    /// they are O(1) per batch, which removes the seconds-to-minutes wedge.
    ///
    /// # Crash contract
    ///
    /// A crash mid-batch may lose the (not yet synced) tail of the batch but
    /// never corrupts:
    ///
    /// * Deletes that did not reach their barrier are lost wholesale — the
    ///   points remain fully live after reopen. All three replay paths
    ///   CRC-check each frame and stop cleanly at a torn tail: vector WAL
    ///   (`storage/mmap/wal_replay.rs::replay_wal_to_index`, op=2 frames),
    ///   payload WAL (`storage/log_payload.rs::replay_wal_from` via
    ///   `WalEntry`, 0xC4 tombstones), BM25 (`bm25_persistence_wal::
    ///   wal_replay`, Remove frames on top of the snapshot).
    /// * `MmapStorage::delete_batch` syncs every delete frame BEFORE any
    ///   hole-punch, so a punched region is always shadowed by a durable
    ///   delete record — no zero-vector resurrection (#898 invariant).
    /// * The removal of the deleted nodes' edges is appended first, behind
    ///   its own barrier in the edge WAL, and applied once the first store
    ///   removed the rows: a crash between the two leaves the nodes without
    ///   edges, and a re-issued delete removes the nodes. The first store's
    ///   refusal takes the append back (`remove_rows_with_edges`).
    /// * A crash BETWEEN the barriers (vector → payload → BM25) can leave a
    ///   point deleted in one store but not the next. That window is not
    ///   new — pre-fix it existed per point, between its three fsyncs — and
    ///   reopen converges: `get()`/search require the (deleted) vector, HNSW
    ///   orphans are removed by the open-time reconciliation in
    ///   `collection/core/recovery.rs`, and the leftover payload/BM25
    ///   entries are exactly what a re-issued delete of the same ids cleans
    ///   up.
    ///
    /// # A step that fails
    ///
    /// The edge cascade and the vector store's removal fail the delete with
    /// nothing removed, in memory or on disk; so does the payload store's
    /// when no id had a vector.
    /// Once a store removed rows, every later step runs whatever an earlier
    /// one answered — the vector index, the quantizer cache, then
    /// [`Self::unindex_removed_rows`] — and the first error is returned at
    /// the end, as the rest of the delete runs (`delete_counted`).
    ///
    /// LOCK ORDER: text_wal(1a, shared, held by the caller) →
    /// node_locks(1c) → vector_storage(2) → payload_storage(3) →
    /// edge_wal_lock(3b), released → caches(4), released → as
    /// [`Self::index_payload_writes`], released → sparse_indexes(9) →
    /// sparse_wal(9a). The size moves by what the batch removed
    /// ([`Self::write_both_stores`]).
    fn delete_vector_core_stores(
        &self,
        ids: &[u64],
        universe: RowUniverse,
        decide: impl FnOnce(&LogPayloadStorage) -> Result<Removal>,
        text_wal: &TextWalShared<'_>,
    ) -> Result<Deleted> {
        // Named until the index follows: a write of one of them that indexes
        // after this delete must take it out again.
        let _storing = self.storage.storing.begin(ids.iter().copied());
        self.write_both_stores(universe, ids, |vector_storage, payload_storage| {
            // Old payloads must be read before the tombstones land — they feed
            // the secondary-index, label-index and range-index removals below.
            let removal = decide(payload_storage)?;
            let ids = &removal.ids;
            let rows = count_rows(universe, &removal, |id| vector_storage.contains(id));
            let had_vectors = ids.iter().any(|&id| vector_storage.contains(id));

            // ONE durability barrier per store for the whole batch (see
            // rustdoc). The first store — the vector store, or the payload
            // store when no id has a vector — removes the rows with the
            // edges around it (`remove_rows_with_edges`): its failure removed
            // nothing, and is returned. Once it removed rows, the delete runs
            // on whatever a later store answers.
            self.remove_rows_with_edges(ids, || {
                vector_storage.delete_batch(ids)?;
                if !had_vectors {
                    payload_storage.delete_batch(ids)?;
                }
                Ok(())
            })?;
            let payloads = if had_vectors {
                payload_storage.delete_batch(ids).map_err(Error::from)
            } else {
                Ok(())
            };
            // edge_wal_lock(3b) released, before pq_cache(4).
            self.unindex_vectors(ids);
            // Under the guards: once they are released, another write may
            // store an id again, and the entry would be its own.
            self.delete_from_deferred_stores(ids);
            let unindexed = self.unindex_removed_rows(&removal, payloads, text_wal);
            Ok(Deleted {
                removal,
                rows,
                unindexed,
            })
        })
    }

    /// Takes `ids` out of the vector index and the quantizer cache.
    ///
    /// LOCK ORDER: as its caller, [`Self::delete_vector_core_stores`] →
    /// pq_cache(4), released.
    fn unindex_vectors(&self, ids: &[u64]) {
        let mut pq_cache = self.storage.pq_cache.write();
        for &id in ids {
            self.storage.index.remove(id);
            pq_cache.remove(&id);
        }
    }

    /// The steps of a delete once its stores removed rows, run to the end
    /// ([`RunToEnd`]): each runs whatever an earlier one answered, and the
    /// first error is returned once all have run — a delete that stopped
    /// at a refusal left rows removed from storage in indexes that still
    /// held them. `payloads` is what the payload store's removal answered:
    /// BM25 (WAL-before-apply, one barrier for the batch, issue #389) and
    /// the secondary, label and range indexes follow the payloads, so they
    /// follow a removal the store made; the sparse indexes follow the rows.
    ///
    /// LOCK ORDER: as the caller's, which holds the storage write guards:
    /// the BM25 index; as [`Self::index_payload_writes`], released;
    /// sparse_indexes(9) → sparse_wal(9a).
    fn unindex_removed_rows(
        &self,
        removal: &Removal,
        payloads: Result<()>,
        text_wal: &TextWalShared<'_>,
    ) -> Result<()> {
        let Removal { ids, old_payloads } = removal;
        let mut steps = RunToEnd::new("delete");
        if steps.run("payload storage", payloads) {
            self.change_text_index(text_wal, &[], ids);
            self.unindex_deleted(ids, old_payloads);
        }
        steps.run("sparse indexes", self.delete_from_sparse_indexes(ids));
        steps.finish()
    }

    /// Removes deleted rows from the payload mirror, then from the
    /// secondary, label and range indexes: the entries of the payload each
    /// one carried, `old_payloads` read per id before the delete
    /// ([`Self::index_payload_changes`], a delete being a write that stores
    /// no payload).
    ///
    /// Called with `payload_storage` still write-held, so no write to these
    /// ids can index a newer payload in between.
    fn unindex_deleted(&self, ids: &[u64], old_payloads: &[Option<serde_json::Value>]) {
        self.storage.payload_mirror.apply_deletes(ids);
        self.index_payload_changes(ids.iter().map(|&id| (id, None)), old_payloads);
    }

    /// Removes IDs from the deferred indexer (persistence feature).
    #[allow(unused_variables)] // `ids` unused when persistence feature is off.
    fn delete_from_deferred_stores(&self, ids: &[u64]) {
        #[cfg(feature = "persistence")]
        if let Some(di) = self.streaming.deferred_indexer.load().as_ref() {
            for &id in ids {
                di.remove(id);
            }
        }
    }

    /// Deletes IDs from sparse indexes with WAL-before-apply.
    ///
    /// Sparse postings go with every row, a metadata row's included: a
    /// SPARSE_NEAR must never reach a deleted id. A delete calls this last,
    /// once its rows are removed, still under its storage write guards: a
    /// write that stores one of the ids again waits for them, so its sparse
    /// vectors are never the ones removed here.
    // The comment below is the contract: one exclusive guard from WAL append
    // through apply, or compaction can snapshot between the phases and drop
    // the delete record.
    #[expect(clippy::significant_drop_tightening)]
    fn delete_from_sparse_indexes(&self, ids: &[u64]) -> Result<()> {
        // Hold one exclusive guard from WAL append through apply so compaction
        // cannot snapshot between the two phases and then discard the record.
        let indexes = self.query.sparse_indexes.write();
        // One barrier per index name instead of one per (name, id): the
        // nested single-append loop cost N_NAMES x N_IDS fsyncs, all held
        // under the exclusive `sparse_indexes` guard above. A delete one
        // index's WAL refuses is taken back off the others: it is reported
        // failed, and must not be replayed into some of them.
        self.sparse_wal_batch().all_or_none(|batch| {
            indexes
                .keys()
                .try_for_each(|name| batch.deletes(&self.sparse_wal_path(name), ids))
        })?;
        for idx in indexes.values() {
            for &id in ids {
                idx.delete(id);
            }
        }
        Ok(())
    }

    /// Returns the collection's size: the vectors of a vector collection,
    /// the rows of a metadata collection, the stored nodes of a graph — with
    /// an embedding, a payload or both, each counted once.
    ///
    /// This reflects the **storage count**, not the number of points
    /// currently indexed in the HNSW graph. During a batch upsert or when
    /// deferred indexing is active, `len()` may temporarily exceed the
    /// HNSW-indexed count until the deferred merge completes. A TTL-expired
    /// point the sweep has not removed yet is still counted, while
    /// [`get`](Self::get) already reads it as `None`.
    ///
    /// O(1): every write keeps the count exact (`collection/core/size.rs`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.size()
    }

    /// Returns true if the collection's size ([`len()`](Self::len)) is zero.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.size() == 0
    }

    /// Returns every row id of the collection, ascending ([`RowUniverse`]):
    /// a vector collection's vectors, a metadata collection's payloads, a
    /// graph's stored nodes. This is [`all_point_ids`](Self::all_point_ids),
    /// the set `scroll_batch` enumerates and [`len`](Self::len) counts —
    /// storage's, so a TTL-expired row the sweep has not removed yet is
    /// listed, while every read surface (`get`, `scroll_batch`, a search, a
    /// `SELECT`, an aggregate, an `UPDATE`) skips it: the ids a sweep
    /// enumerates.
    #[must_use]
    pub fn all_ids(&self) -> Vec<u64> {
        self.all_point_ids()
    }

    /// Returns every row id of the collection, ascending
    /// ([`all_ids`](Self::all_ids)).
    ///
    /// A payload a vector collection stores without a vector is no row of
    /// it, and is not listed: an edge endpoint's payload
    /// (`store_node_payload`), or one an earlier version let
    /// `upsert_metadata` store, which this one refuses (`VELES-016`). It is
    /// unreachable through every read, and a delete of its id removes it.
    #[must_use]
    pub fn all_point_ids(&self) -> Vec<u64> {
        let mut ids = self.row_ids();
        ids.sort_unstable();
        ids
    }

    /// Every id either store holds, a row or not, ascending: what a
    /// `TRUNCATE` deletes, so it leaves nothing behind.
    ///
    /// LOCK ORDER: vector_storage(2), released, then payload_storage(3).
    pub(crate) fn stored_ids(&self) -> Vec<u64> {
        let mut ids = self.storage.vector_storage.read().ids();
        ids.extend(self.storage.payload_storage.read().ids());
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// Number of distinct ids of `removal` that were `rows`, judged by what each
/// stored: a payload and, per `has_vector`, a vector.
fn count_rows(rows: RowUniverse, removal: &Removal, has_vector: impl Fn(u64) -> bool) -> usize {
    let held = removal.ids.iter().zip(&removal.old_payloads);
    held.filter(|(&id, payload)| rows.admits(has_vector(id), payload.is_some()))
        .map(|(&id, _)| id)
        .collect::<rustc_hash::FxHashSet<u64>>()
        .len()
}
