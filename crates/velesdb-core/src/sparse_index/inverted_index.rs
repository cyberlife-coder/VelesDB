//! Sparse inverted index with segment-level isolation.
//!
//! Implements a mutable + frozen segment architecture for concurrent
//! sparse vector insert, delete, and read operations.

use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};

use super::merge::merge_sorted_runs;
use super::mutable_segment::MutableSegment;
use super::types::{PostingEntry, SparseVector};

/// Number of documents in a mutable segment before it freezes.
pub const FREEZE_THRESHOLD: usize = 10_000;

// MutableSegment is in mutable_segment.rs

/// A frozen (read-optimized) segment. The `f32` in the tuple is `max_weight`.
///
/// # Invariants
///
/// Every posting list in `postings` is sorted ascending by `doc_id`. This
/// is required by [`SparseInvertedIndex::get_all_postings`] (which feeds
/// a k-way merge over the per-segment runs) and by
/// `linear_scan_search` and
/// `maxscore_search` (which assume sorted cursors). [`MutableSegment`]
/// enforces the invariant via binary-search insert in `insert` and the
/// merge-join in `merge_batch_postings`; `freeze_inner` moves the
/// already-sorted posting lists into the frozen segment as-is. The
/// persistence layer must preserve it when loading from disk — see the
/// debug assertion in [`Self::new`].
///
/// `pub(crate)` fields are consumed exclusively by `index::sparse::persistence`,
/// which is gated behind `feature = "persistence"`. Without that feature the
/// compiler cannot see those usages, so the lint is suppressed here rather than
/// at the module level to keep the scope as narrow as possible.
#[cfg_attr(not(feature = "persistence"), allow(dead_code))] // Reason: Used by sparse::persistence behind `feature = "persistence"`
pub(crate) struct FrozenSegment {
    /// Posting lists per term. The `f32` is the max absolute weight for that term.
    pub(crate) postings: FxHashMap<u32, (Vec<PostingEntry>, f32)>,
    /// Tombstone set: doc IDs that have been logically deleted.
    tombstones: FxHashSet<u64>,
    /// Every doc ID this segment was built with, tombstoned or not: the O(1)
    /// membership test `contains_live` needs on every insert.
    doc_ids: FxHashSet<u64>,
    /// Number of documents originally in this segment (used by persistence layer).
    pub(crate) doc_count: usize,
}

impl FrozenSegment {
    /// Creates a new frozen segment from postings alone: its documents are
    /// the ids the postings name, and its count is how many there are. The
    /// index holds a document iff some posting list names it, so the count
    /// needs no second source — a snapshot's recorded count can only
    /// disagree with it.
    ///
    /// In debug builds, asserts the "sorted ascending by `doc_id`" invariant
    /// documented on the struct. The check runs only under
    /// `debug_assertions`, so release builds pay no cost. Persistence
    /// layers that synthesise `FrozenSegment` values therefore exercise
    /// the assertion during local / CI test runs before shipping a release
    /// binary that relies on the invariant.
    #[cfg(feature = "persistence")]
    pub(crate) fn new(postings: FxHashMap<u32, (Vec<PostingEntry>, f32)>) -> Self {
        let doc_ids: FxHashSet<u64> = postings
            .values()
            .flat_map(|(entries, _)| entries.iter().map(|e| e.doc_id))
            .collect();
        let doc_count = doc_ids.len();
        Self::with_doc_ids(postings, doc_ids, doc_count)
    }

    /// [`Self::new`] for a caller that already has the segment's documents:
    /// the freeze path, whose `doc_set` equals the ids its postings name
    /// (`SparseInvertedIndex::insert` holds no document with an empty vector).
    fn with_doc_ids(
        postings: FxHashMap<u32, (Vec<PostingEntry>, f32)>,
        doc_ids: FxHashSet<u64>,
        doc_count: usize,
    ) -> Self {
        debug_assert!(
            postings
                .iter()
                .all(|(_, (entries, _))| entries.windows(2).all(|w| w[0].doc_id < w[1].doc_id)),
            "FrozenSegment posting lists must be sorted ascending and deduplicated by doc_id"
        );
        Self {
            postings,
            tombstones: FxHashSet::default(),
            doc_ids,
            doc_count,
        }
    }

    /// Returns `true` if `point_id` is live (held and not tombstoned) here.
    fn contains_live(&self, point_id: u64) -> bool {
        self.doc_ids.contains(&point_id) && !self.tombstones.contains(&point_id)
    }
}

/// Sparse inverted index with segment-level isolation.
///
/// Uses a single `RwLock<MutableSegment>` for writes and a
/// `RwLock<Vec<FrozenSegment>>` for frozen segments. When the mutable
/// segment reaches [`FREEZE_THRESHOLD`] documents it is frozen and a new
/// empty mutable segment is created.
///
/// # Lock ordering
///
/// When both locks are needed, always acquire `mutable` before `frozen`
/// (lock order position 9 in the canonical ordering).
pub struct SparseInvertedIndex {
    mutable: RwLock<MutableSegment>,
    frozen: RwLock<Vec<FrozenSegment>>,
    doc_count: AtomicU64,
}

impl Default for SparseInvertedIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SparseInvertedIndex {
    /// Creates a new, empty sparse inverted index.
    #[must_use]
    pub fn new() -> Self {
        Self {
            mutable: RwLock::new(MutableSegment::new()),
            frozen: RwLock::new(Vec::new()),
            doc_count: AtomicU64::new(0),
        }
    }

    /// Upserts the sparse vector of `point_id`: afterwards the document's
    /// postings are exactly `vector`'s.
    ///
    /// The document is first retired from every segment (removed from the
    /// mutable one, tombstoned in the frozen ones), so a term the previous
    /// vector had and `vector` lacks stops matching, and a document re-upserted
    /// after its segment froze is not held — and scored — twice. `doc_count`
    /// grows only for a genuinely new document.
    ///
    /// An empty `vector` holds nothing: the document is only retired. The
    /// index holds a document iff some posting list names it, the one
    /// membership a snapshot can restore (`FrozenSegment::new` rebuilds it
    /// from the postings alone).
    ///
    /// If the mutable segment reaches [`FREEZE_THRESHOLD`] documents,
    /// it is automatically frozen into an immutable segment.
    pub fn insert(&self, point_id: u64, vector: &SparseVector) {
        let mut seg = self.mutable.write();
        let retired = self.retire_locked(&mut seg, &FxHashSet::from_iter([point_id]));
        if vector.is_empty() {
            if retired > 0 {
                self.doc_count.fetch_sub(retired, Ordering::Relaxed);
            }
            return;
        }
        seg.insert(point_id, vector);
        if retired == 0 {
            self.doc_count.fetch_add(1, Ordering::Relaxed);
        }

        if seg.doc_count >= FREEZE_THRESHOLD {
            self.freeze_inner(&mut seg);
        }
    }

    /// Upserts a batch of sparse vectors while acquiring the mutable lock once.
    ///
    /// Acquires the write lock once for the entire slice, making this significantly
    /// faster than calling `insert` per document in a parallel/bulk context.
    /// Callers building a parallel bulk-import pipeline should chunk their input
    /// and call this method once per chunk rather than calling `insert` per document.
    ///
    /// Same semantics as repeated [`Self::insert`]: each document ends up with
    /// exactly the postings of its **last** entry in the batch, and a last
    /// entry with an empty vector only retires the document.
    pub fn insert_batch_chunk(&self, docs: &[(u64, SparseVector)]) {
        if docs.is_empty() {
            return;
        }

        let mut last: FxHashMap<u64, &SparseVector> = FxHashMap::default();
        for (point_id, vector) in docs {
            last.insert(*point_id, vector);
        }
        let ids: FxHashSet<u64> = last.keys().copied().collect();
        let held_ids: FxHashSet<u64> = last
            .iter()
            .filter(|(_, vector)| !vector.is_empty())
            .map(|(&id, _)| id)
            .collect();
        let (batch_postings, batch_max_weights) = Self::build_batch_buffers(&last);

        let mut seg = self.mutable.write();
        let retired = self.retire_locked(&mut seg, &ids);
        let added = Self::merge_doc_ids(&mut seg, held_ids);
        // Every id was retired above, so each `added` id is newly held.
        if added > retired {
            self.doc_count.fetch_add(added - retired, Ordering::Relaxed);
        } else if retired > added {
            self.doc_count.fetch_sub(retired - added, Ordering::Relaxed);
        }

        Self::merge_batch_into_segment(&mut seg, batch_postings, &batch_max_weights);

        if seg.doc_count >= FREEZE_THRESHOLD {
            self.freeze_inner(&mut seg);
        }
    }

    /// Retires every document of `ids` from every segment — removed from the
    /// mutable one, tombstoned in each frozen one that holds it live — and
    /// returns how many distinct documents the index held. Takes the frozen
    /// lock after the caller's mutable guard (lock order position 9).
    fn retire_locked(&self, seg: &mut MutableSegment, ids: &FxHashSet<u64>) -> u64 {
        let mut held = seg.delete_many(ids);
        let mut frozen_vec = self.frozen.write();
        for frozen_seg in frozen_vec.iter_mut() {
            for &id in ids {
                if frozen_seg.contains_live(id) {
                    frozen_seg.tombstones.insert(id);
                    held.insert(id);
                }
            }
        }
        drop(frozen_vec);
        held.len() as u64
    }

    /// Pre-computes posting entries and max weights from a deduplicated batch.
    fn build_batch_buffers(
        docs: &FxHashMap<u64, &SparseVector>,
    ) -> (FxHashMap<u32, Vec<PostingEntry>>, FxHashMap<u32, f32>) {
        let mut batch_postings: FxHashMap<u32, Vec<PostingEntry>> = FxHashMap::default();
        let mut batch_max_weights: FxHashMap<u32, f32> = FxHashMap::default();

        for (&point_id, vector) in docs {
            for (&term_id, &weight) in vector.indices.iter().zip(vector.values.iter()) {
                batch_postings
                    .entry(term_id)
                    .or_default()
                    .push(PostingEntry {
                        doc_id: point_id,
                        weight,
                    });
                let abs_weight = weight.abs();
                let max_weight = batch_max_weights.entry(term_id).or_insert(0.0);
                if abs_weight > *max_weight {
                    *max_weight = abs_weight;
                }
            }
        }

        (batch_postings, batch_max_weights)
    }

    /// Merges batch doc IDs into the mutable segment, returning the count of new docs.
    fn merge_doc_ids(seg: &mut MutableSegment, batch_doc_ids: FxHashSet<u64>) -> u64 {
        let mut new_docs = 0_u64;
        for point_id in batch_doc_ids {
            if seg.doc_set.insert(point_id) {
                seg.doc_count += 1;
                new_docs += 1;
            }
        }
        new_docs
    }

    /// Merges batch postings and max weights into the mutable segment.
    fn merge_batch_into_segment(
        seg: &mut MutableSegment,
        batch_postings: FxHashMap<u32, Vec<PostingEntry>>,
        batch_max_weights: &FxHashMap<u32, f32>,
    ) {
        for (term_id, updates) in batch_postings {
            let entries = seg.postings.entry(term_id).or_default();
            MutableSegment::merge_batch_postings(entries, updates);

            if let Some(&abs_weight) = batch_max_weights.get(&term_id) {
                let max_weight = seg.max_weights.entry(term_id).or_insert(0.0);
                if abs_weight > *max_weight {
                    *max_weight = abs_weight;
                }
            }
        }
    }

    /// Freezes the current mutable segment (must be called with write lock held).
    fn freeze_inner(&self, seg: &mut MutableSegment) {
        let old = std::mem::replace(seg, MutableSegment::new());

        // Convert MutableSegment -> FrozenSegment
        let mut frozen_postings = FxHashMap::default();
        for (term_id, entries) in old.postings {
            let max_w = old.max_weights.get(&term_id).copied().unwrap_or(0.0);
            frozen_postings.insert(term_id, (entries, max_w));
        }

        // `with_doc_ids` carries the debug_assert on the sorted-by-doc_id
        // invariant, so it fires for freeze-path segments too, not only for
        // those synthesised by the persistence layer.
        let frozen_seg = FrozenSegment::with_doc_ids(frozen_postings, old.doc_set, old.doc_count);

        let mut frozen_vec = self.frozen.write();
        frozen_vec.push(frozen_seg);
    }

    /// Deletes a point from the index.
    ///
    /// Removes it from the mutable segment and tombstones it in every frozen
    /// segment that holds it live. `doc_count` is decremented **only** if the
    /// point was actually present, preventing underflow on double-delete or
    /// delete of a non-existent ID.
    pub fn delete(&self, point_id: u64) {
        // Lock ordering: mutable before frozen (position 9 in canonical order).
        let mut seg = self.mutable.write();
        let retired = self.retire_locked(&mut seg, &FxHashSet::from_iter([point_id]));
        drop(seg);
        if retired > 0 {
            self.doc_count.fetch_sub(retired, Ordering::Relaxed);
        }
    }

    /// Returns `true` if the index holds a live document `point_id`.
    #[must_use]
    pub fn contains(&self, point_id: u64) -> bool {
        // Lock ordering: mutable before frozen (position 9 in canonical order).
        let seg = self.mutable.read();
        if seg.doc_set.contains(&point_id) {
            return true;
        }
        let frozen_vec = self.frozen.read();
        let live = frozen_vec.iter().any(|f| f.contains_live(point_id));
        drop(frozen_vec);
        drop(seg);
        live
    }

    /// Returns the approximate document count in this index.
    ///
    /// Uses `Relaxed` ordering intentionally: readers only need it for
    /// emptiness checks and sizing hints — a stale count changes at most an
    /// estimate, never a result. Actual mutations are protected by write
    /// locks on the segments.
    #[must_use]
    pub fn doc_count(&self) -> u64 {
        self.doc_count.load(Ordering::Relaxed)
    }

    /// Returns the number of live posting entries for a term without materialising
    /// the full `Vec`. Use this in coverage heuristics to avoid a throwaway
    /// allocation; call `get_all_postings` only when the entries themselves are needed.
    ///
    /// # Lock ordering note
    ///
    /// Write paths (`insert`, `delete`, `freeze_inner`) acquire `mutable.write()`
    /// before `frozen.write()` — the canonical ordering. Read paths (`posting_count`,
    /// `get_all_postings`) acquire `frozen.read()` then `mutable.read()` in reverse
    /// order. This is safe because `parking_lot` read locks are non-exclusive and
    /// cannot create a deadlock cycle with the write path. If this code is ever
    /// restructured to hold a write lock on one while acquiring the other in the read
    /// path, it MUST be updated to match the canonical mutable-before-frozen ordering.
    #[must_use]
    pub fn posting_count(&self, term_id: u32) -> usize {
        let mut count: usize = 0;

        {
            let frozen_vec = self.frozen.read();
            for frozen_seg in frozen_vec.iter() {
                if let Some((entries, _)) = frozen_seg.postings.get(&term_id) {
                    count += entries
                        .iter()
                        .filter(|e| !frozen_seg.tombstones.contains(&e.doc_id))
                        .count();
                }
            }
        }

        {
            let seg = self.mutable.read();
            if let Some(entries) = seg.postings.get(&term_id) {
                count += entries.len();
            }
        }

        count
    }

    /// Returns all posting entries for a term across all segments,
    /// filtering tombstoned entries. Result is sorted ascending by `doc_id`
    /// and **deduplicated**: when the same `doc_id` appears in both a
    /// frozen segment (stale) and the mutable segment (fresh, from an
    /// upsert that crossed a freeze boundary) only the mutable entry is
    /// returned — last-write-wins. This matches the dedup semantics of
    /// `get_merged_postings_for_compaction` and prevents downstream
    /// accumulators (`linear_scan_search`, `brute_force_search`,
    /// `prepare_term_data`) from double-counting the stale weight.
    ///
    /// Exploits the per-segment invariant (`postings[term_id]` is already
    /// sorted by `doc_id` in both mutable and frozen segments) to perform a
    /// k-way merge in `O(N · M)` instead of the general `O(N log N)` sort
    /// previously used — `M` steps per posting instead of `log N`, a win
    /// when `M ∈ {1, 2}` (the common case for a single-freeze corpus).
    #[must_use]
    pub fn get_all_postings(&self, term_id: u32) -> Vec<PostingEntry> {
        let frozen_runs = self.collect_frozen_runs(term_id);
        let mutable_run = self.collect_mutable_run(term_id);
        merge_sorted_runs(frozen_runs, mutable_run)
    }

    /// Snapshots each frozen segment's tombstone-filtered posting list for
    /// `term_id`, cloning owned data so the `frozen` read lock is released
    /// before this function returns.
    ///
    /// Entries are cloned out of the lock scope so the subsequent merge
    /// runs without any lock held — this prevents the ABBA deadlock that
    /// would otherwise occur if the reader held both `frozen.read()` and
    /// `mutable.read()` simultaneously while a concurrent writer held
    /// `mutable.write()` and blocked on `frozen.write()`.
    #[inline]
    fn collect_frozen_runs(&self, term_id: u32) -> Vec<Vec<PostingEntry>> {
        let frozen_vec = self.frozen.read();
        frozen_vec
            .iter()
            .filter_map(|seg| {
                let (entries, _) = seg.postings.get(&term_id)?;
                if entries.is_empty() {
                    return None;
                }
                let owned: Vec<PostingEntry> = if seg.tombstones.is_empty() {
                    entries.clone()
                } else {
                    entries
                        .iter()
                        .copied()
                        .filter(|e| !seg.tombstones.contains(&e.doc_id))
                        .collect()
                };
                (!owned.is_empty()).then_some(owned)
            })
            .collect()
    }

    /// Snapshots the mutable segment's posting list for `term_id`, cloning
    /// owned data so the `mutable` read lock is released before this
    /// function returns. See [`Self::collect_frozen_runs`] for the
    /// lock-ordering rationale.
    #[inline]
    fn collect_mutable_run(&self, term_id: u32) -> Vec<PostingEntry> {
        let seg = self.mutable.read();
        seg.postings.get(&term_id).cloned().unwrap_or_default()
    }

    /// Returns the maximum absolute weight for a term across all segments.
    #[must_use]
    pub fn get_global_max_weight(&self, term_id: u32) -> f32 {
        let mut max_w = 0.0_f32;

        {
            let frozen_vec = self.frozen.read();
            for frozen_seg in frozen_vec.iter() {
                if let Some(&(_, w)) = frozen_seg.postings.get(&term_id) {
                    max_w = max_w.max(w);
                }
            }
        }

        {
            let seg = self.mutable.read();
            if let Some(&w) = seg.max_weights.get(&term_id) {
                max_w = max_w.max(w);
            }
        }

        max_w
    }

    /// Collects all unique term IDs from frozen and mutable segments into a set.
    fn collect_term_ids(&self) -> FxHashSet<u32> {
        let mut terms: FxHashSet<u32> = FxHashSet::default();

        {
            let frozen_vec = self.frozen.read();
            for frozen_seg in frozen_vec.iter() {
                terms.extend(frozen_seg.postings.keys());
            }
        }

        {
            let seg = self.mutable.read();
            terms.extend(seg.postings.keys());
        }

        terms
    }

    /// Returns the number of unique terms across all segments.
    #[must_use]
    pub fn term_count(&self) -> usize {
        self.collect_term_ids().len()
    }

    /// Constructs an index from a single frozen segment (used by persistence layer).
    ///
    /// Only called from `index::sparse::persistence`, hence the same feature.
    #[must_use]
    #[cfg(feature = "persistence")]
    pub(crate) fn from_frozen_segment(segment: FrozenSegment) -> Self {
        let doc_count = segment.doc_count as u64;
        Self {
            mutable: RwLock::new(MutableSegment::new()),
            frozen: RwLock::new(vec![segment]),
            doc_count: AtomicU64::new(doc_count),
        }
    }

    /// Returns all unique term IDs across all segments.
    #[must_use]
    pub fn all_term_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.collect_term_ids().into_iter().collect();
        ids.sort_unstable();
        ids
    }

    /// Merges all segments into a single map for disk compaction.
    ///
    /// Filters tombstoned entries and recalculates max weights.
    /// Returns `(term_id -> (postings, max_weight))`.
    ///
    /// ## Last-write-wins semantics
    ///
    /// The mutable segment holds the newest writes; frozen segments sit
    /// in `self.frozen` with the **oldest** at index 0 and the **newest**
    /// at the tail (push-append at freeze time). To preserve newest-wins
    /// across every pair of sources — mutable vs frozen, and frozen-N vs
    /// frozen-M — entries are appended to the per-term buffer in this
    /// order: mutable first, then frozen segments **newest-first** (via
    /// `frozen_vec.iter().rev()`). A stable `sort_by_key` preserves the
    /// relative order of equal-`doc_id` entries, so `dedup_by_key` (which
    /// retains the first occurrence) keeps the mutable entry when present,
    /// otherwise the newest frozen entry.
    ///
    /// Matches the dedup contract of
    /// [`Self::get_all_postings`] — both paths select the latest weight
    /// for a `doc_id` that appears in multiple segments.
    #[must_use]
    pub fn get_merged_postings_for_compaction(&self) -> FxHashMap<u32, (Vec<PostingEntry>, f32)> {
        let mut merged: FxHashMap<u32, Vec<PostingEntry>> = FxHashMap::default();

        // Insert mutable entries FIRST — they are the newest writes.
        {
            let seg = self.mutable.read();
            for (&term_id, entries) in &seg.postings {
                let dest = merged.entry(term_id).or_default();
                dest.extend_from_slice(entries);
            }
        }

        // Append frozen entries newest-first (reverse iteration) and
        // filter tombstones. Newer frozen segments therefore precede older
        // ones for any shared `doc_id`, which the stable sort preserves
        // and `dedup_by_key` converts into last-write-wins.
        {
            let frozen_vec = self.frozen.read();
            for frozen_seg in frozen_vec.iter().rev() {
                for (&term_id, (entries, _)) in &frozen_seg.postings {
                    let dest = merged.entry(term_id).or_default();
                    for entry in entries {
                        if !frozen_seg.tombstones.contains(&entry.doc_id) {
                            dest.push(*entry);
                        }
                    }
                }
            }
        }

        // Sort by doc_id then dedup, keeping the first occurrence per doc_id.
        // Because entries were appended mutable-first then frozen newest-first,
        // the first occurrence of any shared doc_id after the stable sort is
        // the newest source — full last-write-wins across all segment pairs.
        let mut result: FxHashMap<u32, (Vec<PostingEntry>, f32)> = FxHashMap::default();
        for (term_id, mut entries) in merged {
            entries.sort_by_key(|e| e.doc_id);
            entries.dedup_by_key(|e| e.doc_id);

            if entries.is_empty() {
                continue;
            }

            let max_w = entries
                .iter()
                .map(|e| e.weight.abs())
                .fold(0.0_f32, f32::max);
            result.insert(term_id, (entries, max_w));
        }

        result
    }

    /// Returns the number of frozen segments (for testing).
    #[cfg(test)]
    fn frozen_count(&self) -> usize {
        self.frozen.read().len()
    }

    /// Returns the mutable segment doc count (for testing).
    #[cfg(test)]
    fn mutable_doc_count(&self) -> usize {
        self.mutable.read().doc_count
    }
}

#[cfg(test)]
#[path = "inverted_index_tests.rs"]
mod tests;
