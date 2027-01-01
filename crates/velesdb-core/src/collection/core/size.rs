//! A collection's size: one count behind every size surface.
//!
//! [`Collection::len`], [`Collection::is_empty`] and `config().point_count`
//! — and through them every view and binding: `VectorCollection`,
//! `GraphCollection`, `MetadataCollection`, `AnyCollection`, the REST,
//! Python, Tauri and CLI counts — as well as ANALYZE's `row_count` and the
//! MATCH planner's `total_nodes` read one counter, in O(1). What it counts is
//! the collection's rows, by the rule every SELECT reads them by
//! ([`RowUniverse`]): a vector collection's vectors, a metadata collection's
//! payloads, a graph's stored nodes — with an embedding, a payload or both,
//! each counted once (`|V ∪ P|`).
//!
//! # How the count stays exact
//!
//! `Collection::open` counts it from storage ([`RowUniverse::count`]: for a
//! graph with embeddings, `min(|V|, |P|)` id lookups, once). From there,
//! every write that can change which ids a store holds runs through
//! [`RowStores`], which a row write gets them through, or
//! [`Collection::write_both_stores`], a delete's. Both hold the node locks of
//! the write's ids ([`NodeLocks`], a stripe per id), measure what it changed
//! and move the counter by it while its storage guards are held:
//!
//! * a write of rows with vectors, and a delete, hold both stores' write
//!   guards: they measure the size itself before and after, or, on a graph,
//!   how many of their ids are nodes;
//! * a write of payloads alone holds the payload store's guard only. It
//!   cannot change a vector collection's size, `|V|`: one of its payload
//!   writes — `upsert_metadata` — checks, under the node locks, that each id
//!   stores a vector. A metadata collection's is `|P|`. On a graph,
//!   `|V ∪ P|`, it reads which of its ids the vector store holds through that
//!   store's shared id index (`held_ids`: the index's own lock, no store
//!   guard), then counts the nodes among its ids before and after it writes:
//!   every write that can change an id's membership of either store holds
//!   that id's lock while it does, so the membership read stays true until
//!   the size moved.
//!
//! So a delete lands wholly before or after a write of the same id: a row
//! keeps both its vector and its payload or loses both, and a payload stored
//! in a vector collection belongs to a row.
//!
//! Two writes that can change the same part of the size are ordered, by a
//! guard one of them holds for writing or by a node lock, so their
//! measurements and updates never interleave: the counter is exact whenever
//! no write is in flight, and never transiently off — a reader holding both
//! stores' read guards reads it equal to a recount, every size move made
//! under the write guard of the store whose change it counts
//! (`size_tests.rs` races writers against one).
//! A write that fails part-way is measured all the same — what it left in
//! storage is what moved.
//!
//! A store mutation made outside these entry points would leave the
//! count off until the next open. Two things guard against one: they are the
//! only code in the crate that takes a storage write guard to change which
//! ids a store holds — the others take one to flush (the two flushes), to
//! compact (`compact_vector_storage`, which rewrites the vector file but keeps
//! every id) or, in `open`, to drain the replayed WAL ids — which a search for
//! `vector_storage.write()` / `payload_storage.write()` checks; and
//! `size_tests.rs` drives every write path of every kind of collection and
//! compares the count with a recount.

use std::cell::RefCell;
use std::sync::atomic::Ordering;

use rustc_hash::FxHashSet;

use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::lock_audit::{Mutex, MutexGuard};
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};

use super::row_undo::RowsUndo;

impl RowUniverse {
    /// The size counted from both stores: O(1), except for a graph whose two
    /// stores both hold ids, where the ids of the smaller store are looked
    /// up in the larger one's index. `Collection::open` counts it once.
    pub(crate) fn count(self, vectors: &MmapStorage, payloads: &LogPayloadStorage) -> usize {
        match self {
            Self::Vectors => vectors.len(),
            Self::Payloads => payloads.len(),
            Self::StoredNodes => node_count(vectors, payloads),
        }
    }
}

/// `|V ∪ P|` = `|V| + |P| - |V ∩ P|`, the intersection counted by probing
/// the larger store with each id of the smaller.
fn node_count(vectors: &MmapStorage, payloads: &LogPayloadStorage) -> usize {
    let in_both = if vectors.len() <= payloads.len() {
        vectors
            .ids()
            .into_iter()
            .filter(|&id| payloads.contains(id))
            .count()
    } else {
        payloads
            .ids()
            .into_iter()
            .filter(|&id| vectors.contains(id))
            .count()
    };
    vectors.len() + payloads.len() - in_both
}

/// How many of the distinct `ids` either store holds: the part of a graph's
/// size a write over them can change.
fn nodes_among(vectors: &MmapStorage, payloads: &LogPayloadStorage, ids: &[u64]) -> usize {
    ids.iter()
        .filter(|&&id| vectors.contains(id) || payloads.contains(id))
        .count()
}

impl Collection {
    /// The collection's size (its [`RowUniverse`]'s ids), in O(1).
    pub(crate) fn size(&self) -> usize {
        self.storage.size.load(Ordering::Relaxed)
    }

    /// How many vectors the collection stores: its size only for a vector
    /// collection. What sizes a vector search reads it.
    pub(crate) fn vector_count(&self) -> usize {
        self.storage.vector_storage.read().len()
    }

    /// Moves the size from `before` to `after`, as the caller measured them
    /// under the guards of its write, which it still holds.
    fn move_size(&self, before: usize, after: usize) {
        if after >= before {
            self.storage
                .size
                .fetch_add(after - before, Ordering::Relaxed);
        } else {
            self.storage
                .size
                .fetch_sub(before - after, Ordering::Relaxed);
        }
    }

    /// Runs `write` on the payload store alone, under its write guard, and
    /// moves the size by what it changed; the caller holds the node locks of
    /// `ids` (distinct), the ids `write` writes or removes. `write` may ask
    /// whether an id holds a vector, which a graph's node write creates a
    /// node by: read from the store's shared id index, it stays true while
    /// those locks are held.
    ///
    /// LOCK ORDER: node_locks(1c, held by the caller) → payload_storage(3).
    fn write_payloads_locked<T>(
        &self,
        rows: RowUniverse,
        ids: &[u64],
        write: impl FnOnce(HasVector<'_>, &mut LogPayloadStorage) -> T,
    ) -> T {
        let in_vectors = held_by(ids, |id| self.storage.held_vector_ids.contains(id));
        #[cfg(test)]
        super::write_hooks::after_node_membership();
        let mut payloads = self.storage.payload_storage.write();
        let measure = |payloads: &LogPayloadStorage| match rows {
            RowUniverse::StoredNodes => {
                let is_node = |id: &&u64| in_vectors.contains(id) || payloads.contains(**id);
                ids.iter().filter(is_node).count()
            }
            RowUniverse::Payloads => payloads.len(),
            RowUniverse::Vectors => 0,
        };
        let before = measure(&payloads);
        let written = write(&|id| in_vectors.contains(&id), &mut payloads);
        self.move_size(before, measure(&payloads));
        // Released only once the size moved (module doc).
        drop(payloads);
        written
    }

    /// Runs `write` on both stores under their write guards and moves the
    /// size by what it changed; `rows` are the collection's, read by the
    /// caller before it takes any lock, and `ids` the ids `write` writes or
    /// removes. It holds the node locks of its ids too: on a graph, so no
    /// write measuring against one store's membership of them runs
    /// meanwhile; on a vector collection, so no payload write that checked
    /// they store vectors (`upsert_metadata`) runs meanwhile; on every kind,
    /// so no row write of them
    /// ([`Self::write_rows_whole`]) runs between its stores and its sparse
    /// vectors.
    ///
    /// LOCK ORDER: node_locks(1c) → as [`Self::write_both_locked`].
    pub(crate) fn write_both_stores<T>(
        &self,
        rows: RowUniverse,
        ids: &[u64],
        write: impl FnOnce(&mut MmapStorage, &mut LogPayloadStorage) -> T,
    ) -> T {
        let ids = distinct(ids);
        let _nodes = self.storage.node_locks.lock(&ids);
        self.write_both_locked(rows, &ids, write)
    }

    /// The write of [`Self::write_both_stores`], for a caller that holds the
    /// node locks of `ids` (distinct).
    ///
    /// LOCK ORDER: node_locks(1c, held by the caller) → vector_storage(2) →
    /// payload_storage(3).
    fn write_both_locked<T>(
        &self,
        rows: RowUniverse,
        ids: &[u64],
        write: impl FnOnce(&mut MmapStorage, &mut LogPayloadStorage) -> T,
    ) -> T {
        #[cfg(test)]
        super::write_hooks::after_node_membership();
        let mut vectors = self.storage.vector_storage.write();
        let mut payloads = self.storage.payload_storage.write();
        let measure = |vectors: &MmapStorage, payloads: &LogPayloadStorage| match rows {
            RowUniverse::StoredNodes => nodes_among(vectors, payloads, ids),
            _ => rows.count(vectors, payloads),
        };
        let before = measure(&vectors, &payloads);
        let written = write(&mut vectors, &mut payloads);
        self.move_size(before, measure(&vectors, &payloads));
        // Released only once the size moved (module doc).
        drop(payloads);
        drop(vectors);
        written
    }
}

/// Whether an id holds a vector, as a payload write may ask.
pub(super) type HasVector<'a> = &'a dyn Fn(u64) -> bool;

/// The two stores of a row write — an upsert, bulk or not, storing a vector
/// and its payload per id, or a payload alone — as
/// [`Collection::write_rows_whole`] hands them over. It holds `text_wal` (1a)
/// shared and then the node locks (1c) of the write's ids for as long as it
/// lives: across the stores, the sparse vectors and the BM25 change, which
/// therefore goes through [`RowStores::change_text_index`], never `text_wal`
/// taken again. A delete takes the same two first
/// (`Collection::delete_counted`) and removes the sparse vectors under them,
/// so it lands wholly before or wholly after the write, and so does another
/// row write of one of its ids: an id ends with its vector, its payload and
/// its sparse vectors from one write, or none of them, and its BM25 document
/// follows whichever came last. The histograms are not changed under the
/// locks: their I/O lock (12) is taken with no other lock held.
pub(crate) struct RowStores<'c> {
    collection: &'c Collection,
    rows: RowUniverse,
    /// The ids the write stores, each once.
    ids: Vec<u64>,
    undo: RefCell<RowsUndo>,
    text_wal: super::crud_indexing::TextWalShared<'c>,
    _nodes: Vec<MutexGuard<'c, ()>>,
}

impl<'c> RowStores<'c> {
    /// Takes the locks of a write of `ids` and reads what the stores hold of
    /// them; `sparse` says, asked once the node locks are held, whether the
    /// write may change sparse vectors.
    ///
    /// # Errors
    ///
    /// That of reading what the write would replace.
    ///
    /// LOCK ORDER: config(1), released → text_wal(1a, shared) →
    /// node_locks(1c), both kept → `sparse`'s, released →
    /// vector_storage(2), released →
    /// payload_storage(3), released.
    pub(super) fn of(
        collection: &'c Collection,
        ids: &[u64],
        sparse: impl FnOnce() -> bool,
    ) -> Result<Self> {
        let rows = collection.row_universe();
        let ids = distinct(ids);
        let text_wal = collection.text_wal_shared();
        let nodes = collection.storage.node_locks.lock(&ids);
        Ok(Self {
            collection,
            rows,
            undo: RefCell::new(RowsUndo::of(collection, &ids, sparse())?),
            ids,
            text_wal,
            _nodes: nodes,
        })
    }

    /// Runs `write` on the payload store alone, for a write that stores no
    /// vector: neither a vector write nor a vector search waits for it.
    ///
    /// # Errors
    ///
    /// `write`'s. What it stored, if anything, is taken back with the rest
    /// of the row write ([`Self::take_back`]): the payload log refuses the one
    /// append of `write` whole.
    pub(crate) fn payloads<T>(
        &self,
        write: impl FnOnce(HasVector<'_>, &mut LogPayloadStorage) -> Result<T>,
    ) -> Result<T> {
        self.collection
            .write_payloads_locked(self.rows, &self.ids, |has_vector, payloads| {
                let start = payloads.log_place();
                let written = write(has_vector, payloads);
                let appended = start..payloads.log_place();
                self.undo.borrow_mut().payloads_appended(appended);
                written
            })
    }

    /// Runs `write` on both stores in one hold of their guards: a read finds
    /// each row as it was or as the write leaves it, never the payload of one
    /// with the vector of the other.
    ///
    /// The payloads are stored first: a crash between the two logs leaves a
    /// payload without a vector, which is no row — every read skips it, and
    /// a delete or the next write of the id clears it — never a vector
    /// without the payload written with it.
    ///
    /// # Errors
    ///
    /// `write`'s, once what it stored is taken back.
    pub(crate) fn both<T>(
        &self,
        write: impl FnOnce(&mut MmapStorage, &mut LogPayloadStorage) -> Result<T>,
    ) -> Result<T> {
        let written =
            self.collection
                .write_both_locked(self.rows, &self.ids, |vectors, payloads| {
                    let (revision, start) = (vectors.changes().revision(), vectors.log_place());
                    let payloads_start = payloads.log_place();
                    let written = write(vectors, payloads);
                    let mut undo = self.undo.borrow_mut();
                    undo.payloads_appended(payloads_start..payloads.log_place());
                    if vectors.changes().revision() != revision {
                        undo.vectors_appended(start..vectors.log_place());
                    }
                    written.inspect_err(|_| undo.take_back(self.collection, vectors, payloads))
                });
        #[cfg(test)]
        super::write_hooks::after_row_stores();
        written
    }

    /// Takes back what the stores accepted of a write refused after them,
    /// and returns the ids it had stored, or `None` when they hold nothing
    /// of it.
    pub(super) fn take_back(self) -> Option<Vec<u64>> {
        if self.undo.borrow().is_empty() {
            return None;
        }
        self.collection
            .write_both_locked(self.rows, &self.ids, |vectors, payloads| {
                self.undo
                    .borrow_mut()
                    .take_back(self.collection, vectors, payloads);
            });
        Some(self.ids)
    }

    /// Applies the write's BM25 change under the `text_wal` guard this holds
    /// ([`Collection::change_text_index`]), so a delete of one of its
    /// ids sees the document added or not at all.
    pub(crate) fn change_text_index(&self, adds: &[(u64, String)], removes: &[u64]) {
        self.collection
            .change_text_index(&self.text_wal, adds, removes);
    }
}

/// `ids` without repeats, in no particular order.
pub(super) fn distinct(ids: &[u64]) -> Vec<u64> {
    ids.iter()
        .copied()
        .collect::<FxHashSet<u64>>()
        .into_iter()
        .collect()
}

/// The ids of `ids` that `holds` holds.
fn held_by(ids: &[u64], holds: impl Fn(u64) -> bool) -> FxHashSet<u64> {
    ids.iter().copied().filter(|&id| holds(id)).collect()
}

/// How many node locks a collection has: a write takes those of its ids' stripes.
const NODE_LOCKS: u64 = 64;

/// A collection's node locks (lock order position **1c**). A row write holds
/// those of its ids across its stores, its sparse vectors and its BM25 change
/// ([`RowStores`]), and a delete across all it removes
/// ([`Collection::write_both_stores`]), so whether a store holds one of them
/// stays as it was read. Stripes, not one lock per id: ids sharing a stripe
/// serialize, others do not. A read never takes them.
pub(crate) struct NodeLocks {
    stripes: Box<[Mutex<()>]>,
}

impl NodeLocks {
    pub(crate) fn new() -> Self {
        Self {
            stripes: (0..NODE_LOCKS).map(|_| Mutex::new(())).collect(),
        }
    }

    /// Locks the stripes of `ids`, in ascending stripe order, so two writes
    /// never wait on each other's stripes in a cycle.
    fn lock(&self, ids: &[u64]) -> Vec<MutexGuard<'_, ()>> {
        let mut stripes: Vec<usize> = ids.iter().map(|&id| stripe_of(id)).collect();
        stripes.sort_unstable();
        stripes.dedup();
        stripes
            .into_iter()
            .map(|i| self.stripes[i].lock())
            .collect()
    }
}

/// The stripe of `id`: below `NODE_LOCKS`, so it fits a `usize`.
fn stripe_of(id: u64) -> usize {
    usize::try_from((id ^ (id >> 32)) % NODE_LOCKS).unwrap_or_default()
}
