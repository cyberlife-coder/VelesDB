//! What a vector search merges besides the index's results: points written
//! but not indexed yet. The async index builder holds the points
//! `upsert_bulk`'s V2 path wrote that the graph has not linked; the deferred
//! indexer buffers writes it has not inserted. Together they are the
//! collection's *unindexed* points.
//!
//! A graph walk cannot reach those points, or reaches a copy older than the
//! one written since, so every search handles them itself, in one place
//! ([`Collection::merge_pending`]). Three rules make that correct whatever
//! the search:
//!
//! - **The unindexed ids are read before the index search**
//!   ([`Collection::snapshot_pending`]). Each of the two sources drops a
//!   point only after indexing it, so a snapshot taken before the walk holds
//!   every point the walk could miss: the point was either indexed before the
//!   walk started, and the walk can reach it, or still held when the snapshot
//!   was taken. Read after the walk, a source could already have dropped a
//!   point the walk had already missed. [`PendingSnapshot`] comes only from
//!   `snapshot_pending`, and [`Collection::search_merging_pending`] takes it
//!   before running the search it is given.
//! - **Storage is the one source of truth for an unindexed point.** Each is
//!   scored on the vector storage holds for it now: a point deleted since is
//!   skipped, one written again since is scored on its newest vector, and an
//!   id several sources hold is scored once. The index's own result for an
//!   unindexed id is dropped before ranking — it may be an older copy — so
//!   only the current one competes, and the index is asked for more when
//!   such ids crowd its `k`, so the next point it ranks is not left out.
//! - **The merge keeps every point the search admits**
//!   ([`PendingRestriction`]): those of the ids it is restricted to (a
//!   filter's prefilter, a graph anchor set). The read that asked cuts to its
//!   `k`, once it has judged the rows and scored again those written since
//!   (`live.rs`): cut here, a page would miss the row that takes the place of
//!   one the read refuses or finds moved away.
//! - **An unindexed point never stands for an indexed one the walk did not
//!   reach** ([`Merged::counts`]). The merge scores every unindexed point, near
//!   or far, where the index gives its nearest: past the last row it gave, an
//!   indexed row nobody has seen may come first.
//!
//! Scoring reads storage in chunks of [`SCORE_CHUNK`] ids, taking and
//! releasing the `vector_storage` read guard per chunk, so a writer waits at
//! most one chunk's scan rather than the whole one.

use std::sync::Arc;

use roaring::RoaringBitmap;
use rustc_hash::FxHashSet;

use super::rewritten::WritesSeen;
use crate::collection::core::Idle;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::scored_result::ScoredResult;
use crate::storage::VectorStorage;

/// How many unindexed ids are scored under one `vector_storage` read guard.
const SCORE_CHUNK: usize = 256;

/// How many ids a merge reads and inserts under one `vector_storage` read
/// guard ([`Collection::index_current`]).
pub(crate) const MERGE_CHUNK: usize = 256;

/// Which unindexed points a search admits: every one, or those of the ids it
/// is restricted to.
#[derive(Clone, Copy)]
pub(crate) struct PendingRestriction<'a>(Option<&'a RoaringBitmap>);

impl<'a> PendingRestriction<'a> {
    /// Every unindexed point.
    pub(crate) const NONE: Self = Self(None);

    /// Only the ids `bitmap` holds, admitted as the index's bitmap searches
    /// admit them: an id past `u32::MAX`, which a bitmap cannot hold, passes.
    pub(crate) const fn within(bitmap: &'a RoaringBitmap) -> Self {
        Self(Some(bitmap))
    }

    fn admits(self, id: u64) -> bool {
        self.0
            .is_none_or(|bitmap| u32::try_from(id).map_or(true, |id32| bitmap.contains(id32)))
    }
}

/// The unindexed ids — the async builder's and the deferred indexer's, each
/// once, sorted — read before an index search.
#[derive(Clone, Debug)]
pub(crate) struct PendingSnapshot {
    ids: Arc<[u64]>,
    /// Where the search starts among the writes (`rewritten.rs`).
    seen: WritesSeen,
}

impl PendingSnapshot {
    /// A snapshot naming `ids`, in any order, read after `seen`.
    pub(crate) fn new(mut ids: Vec<u64>, seen: WritesSeen) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self {
            ids: ids.into(),
            seen,
        }
    }

    /// Whether `id` is unindexed.
    pub(super) fn holds(&self, id: u64) -> bool {
        self.ids.binary_search(&id).is_ok()
    }

    /// Where the search starts among the writes.
    pub(super) fn seen(&self) -> &WritesSeen {
        &self.seen
    }
}

/// What the index answered to one ask: its rows, and how many were asked for.
pub(crate) struct IndexAnswer {
    pub(crate) rows: Vec<ScoredResult>,
    pub(crate) asked: usize,
}

/// The rows of an index search and the unindexed points, and which of them a read may count toward its page.
#[derive(Debug)]
pub(crate) struct Merged {
    pub(crate) rows: Vec<ScoredResult>,
    counting: Counting,
    /// Where the search started among the writes, `None` when it asked no
    /// index.
    pub(super) seen: Option<WritesSeen>,
    /// The rows scored again because they were written meanwhile
    /// ([`Collection::bring_current`]).
    pub(super) rewritten: FxHashSet<u64>,
}

/// Which rows of a [`Merged`] answer no unseen indexed row can precede, as far
/// as the walk can tell.
#[derive(Debug)]
enum Counting {
    /// Every row: the index gave all it can.
    Every,
    /// The rows that rank no later than this score, the last the index gave:
    /// it gave as many as asked, and the ones it did not give rank after.
    UpTo(f32),
    /// The rows of the index alone: it gave fewer than asked and holds
    /// others, so its walk was cut short and says nothing of where the others
    /// rank. One written since the walk is not such a row.
    Indexed(PendingSnapshot),
}

impl Merged {
    /// `rows`, all of which count, with nothing written since they were read.
    #[cfg(test)]
    pub(crate) fn indexed(rows: Vec<ScoredResult>) -> Self {
        Self {
            rows,
            counting: Counting::Every,
            seen: None,
            rewritten: FxHashSet::default(),
        }
    }

    /// Whether a read may count `row` toward its page.
    pub(super) fn counts(&self, row: &ScoredResult, higher_is_better: bool) -> bool {
        match &self.counting {
            Counting::Every => true,
            Counting::UpTo(last) => {
                crate::distance::rank_scores(row.score, *last, higher_is_better).is_le()
            }
            Counting::Indexed(pending) => {
                !pending.holds(row.id) && !self.rewritten.contains(&row.id)
            }
        }
    }
}

impl Counting {
    /// What `answer` lets a read count, given what was `pending` before it.
    /// `gave_all` says whether the index holds no row besides those of the
    /// answer and the unindexed ones; only a short answer asks it.
    fn of(
        answer: &IndexAnswer,
        pending: &PendingSnapshot,
        metric: DistanceMetric,
        gave_all: impl FnOnce() -> bool,
    ) -> Self {
        let better = metric.higher_is_better();
        let last = answer
            .rows
            .iter()
            .map(|row| row.score)
            .max_by(|a, b| crate::distance::rank_scores(*a, *b, better));
        match last {
            Some(last) if answer.rows.len() >= answer.asked => Self::UpTo(last),
            _ if gave_all() => Self::Every,
            _ => Self::Indexed(pending.clone()),
        }
    }
}

impl Collection {
    /// Reads every unindexed id. Take it **before** the index search whose
    /// results it is merged with (see the module doc). Where the search
    /// starts among the writes is noted first: a row a write stored or moved
    /// before is then in the index, in a queue read after, or named by the
    /// write still running.
    pub(crate) fn snapshot_pending(&self) -> PendingSnapshot {
        let seen = self.writes_seen();
        let mut ids = self
            .streaming
            .async_index_builder
            .load()
            .as_ref()
            .map(|aib| aib.pending_ids())
            .unwrap_or_default();
        if let Some(deferred) = self.streaming.deferred_indexer.load().as_ref() {
            ids.extend(deferred.ids());
        }
        PendingSnapshot::new(ids, seen)
    }

    /// Runs `index_search` (given how many results to return) between a
    /// pending snapshot and the merge, so a single-query search cannot take
    /// them in the wrong order, and again for more while unindexed ids crowd
    /// its `k` ([`Self::index_results_past_pending`]).
    ///
    /// # Errors
    ///
    /// Returns what `index_search` returns.
    pub(crate) fn search_merging_pending(
        &self,
        query: &[f32],
        k: usize,
        metric: DistanceMetric,
        restriction: PendingRestriction<'_>,
        index_search: impl Fn(usize) -> Result<Vec<ScoredResult>>,
    ) -> Result<Merged> {
        let pending = self.snapshot_pending();
        let first = index_search(k)?;
        let answer = Self::index_results_past_pending(&pending, k, first, index_search)?;
        self.merge_pending(answer, &pending, query, metric, restriction)
    }

    /// `rows`, an index search for `k`, or — while the unindexed ids among
    /// them leave fewer than `k` others — `index_search` run again for more.
    /// The merge drops the index's result for an unindexed id, so without the
    /// refetch an id the index still holds, overwritten since, would take the
    /// place of the next point the index ranks rather than leave it to that
    /// point.
    ///
    /// Each refetch asks for at least twice as many as the last (and for `k`
    /// plus the unindexed ids just seen, if more), never more than `k` plus
    /// the snapshot's size, which no unindexed ids can crowd out. So it runs
    /// none unless an unindexed id is among the results, and at most
    /// `ceil(log2((k + |snapshot|) / k))` times: 4 for 100 crowding ids at
    /// `k = 10`.
    ///
    /// A refetch for `n` results needs all `n` from the index, not `k`: up to
    /// `n - k` of them may be unindexed ids the merge drops. So the index
    /// search a refetch runs is asked for `n` live results, and walks past
    /// nodes a delete or an upsert left behind until it has them.
    ///
    /// # Errors
    ///
    /// Returns what `index_search` returns.
    pub(crate) fn index_results_past_pending(
        pending: &PendingSnapshot,
        k: usize,
        mut rows: Vec<ScoredResult>,
        index_search: impl Fn(usize) -> Result<Vec<ScoredResult>>,
    ) -> Result<IndexAnswer> {
        let cap = k.saturating_add(pending.ids.len());
        let mut asked = k;
        loop {
            let masked = rows.iter().filter(|r| pending.holds(r.id)).count();
            // Fewer than asked for: asking for more finds no more.
            if masked == 0 || rows.len() < asked || rows.len() - masked >= k {
                return Ok(IndexAnswer { rows, asked });
            }
            let wanted = asked
                .saturating_mul(2)
                .max(k.saturating_add(masked))
                .min(cap);
            if wanted <= asked {
                return Ok(IndexAnswer { rows, asked });
            }
            asked = wanted;
            rows = index_search(asked)?;
        }
    }

    /// Merges `answer` with the unindexed points `pending` names that
    /// `restriction` admits, each scored on its current vector, after
    /// dropping the index's result for every unindexed id. Every row is kept,
    /// in no order: the read ranks them and cuts (module doc).
    pub(crate) fn merge_pending(
        &self,
        answer: IndexAnswer,
        pending: &PendingSnapshot,
        query: &[f32],
        metric: DistanceMetric,
        restriction: PendingRestriction<'_>,
    ) -> Result<Merged> {
        let seen = Some(pending.seen.clone());
        let rewritten = FxHashSet::default();
        if pending.ids.is_empty() {
            // Only a row written meanwhile can fail to count.
            let counting = Counting::of(&answer, pending, metric, || false);
            return Ok(Merged {
                rows: answer.rows,
                counting,
                seen,
                rewritten,
            });
        }
        let counting = Counting::of(&answer, pending, metric, || {
            let given: FxHashSet<u64> = answer.rows.iter().map(|row| row.id).collect();
            let index = &self.storage.index;
            index.maps_only(|id| given.contains(&id) || pending.holds(id))
        });
        let mut rows = answer.rows;
        rows.retain(|row| !pending.holds(row.id));
        let admitted: Vec<u64> = pending
            .ids
            .iter()
            .copied()
            .filter(|&id| restriction.admits(id))
            .collect();
        rows.extend(self.score_current(query, &admitted)?);
        Ok(Merged {
            rows,
            counting,
            seen,
            rewritten,
        })
    }

    /// Scores each id on the vector storage holds for it now
    /// ([`Self::stored_score`]). An id storage no longer holds is skipped.
    pub(super) fn score_current(&self, query: &[f32], ids: &[u64]) -> Result<Vec<ScoredResult>> {
        let mut scored = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(SCORE_CHUNK) {
            let storage = self.storage.vector_storage.read();
            for &id in chunk {
                let score = self.stored_score(query, id, &storage)?;
                scored.extend(score.map(|score| ScoredResult::new(id, score)));
            }
            drop(storage);
        }
        Ok(scored)
    }

    /// Indexes what storage holds now for `ids` and returns the ids it
    /// settled: inserted, already held by the graph as storage holds them
    /// (`HnswIndex::insert_batch_unless_indexed`), no longer in storage and so
    /// taken out of the index, or
    /// holding a vector of the wrong dimension, which no merge could index
    /// (logged, and left out of the index rather than re-queued forever).
    /// An id it could not read or insert is not returned, so the merge that
    /// asked keeps it queued; one warning counts those, whatever their number.
    ///
    /// Each chunk of [`MERGE_CHUNK`] ids is read and inserted under one
    /// `vector_storage` (position 2) read guard. A delete or an upsert writes
    /// storage under the write guard before it touches the index (the order
    /// `delete_vector_core_stores` holds it in), so it lands wholly before
    /// the chunk is read, and the merge indexes what it left, or after the
    /// chunk is inserted, and its own index write comes last: a merge never
    /// puts a deleted point back nor overwrites a newer write with the
    /// vector it read. A writer waits at most one chunk's insert. A chunk the
    /// graph refuses is all-or-nothing, so its ids are retried one at a time,
    /// each read and inserted under a guard of its own: the retries never
    /// hold a writer for longer than one vector's insert.
    pub(crate) fn index_current(&self, ids: &[u64]) -> Vec<u64> {
        let dimension = self.storage.config.read().dimension;
        let mut settled = Vec::with_capacity(ids.len());
        let mut kept = KeptIds::default();
        for chunk in ids.chunks(MERGE_CHUNK) {
            let refused = self.index_chunk(chunk, dimension, &mut settled, &mut kept);
            if chunk.len() == 1 {
                kept.refused(&refused);
                continue;
            }
            for id in refused.ids {
                let refused = self.index_chunk(&[id], dimension, &mut settled, &mut kept);
                kept.refused(&refused);
            }
        }
        kept.report(ids.len());
        settled
    }

    /// Those of `ids` the index does not map to what storage holds, linked or
    /// not, a row that cannot be read among them.
    ///
    /// LOCK ORDER: `vector_storage`(2, read) → HNSW index (internal), for each
    /// chunk of [`MERGE_CHUNK`] ids.
    pub(crate) fn not_mapped_as_stored(&self, ids: &[u64]) -> Vec<u64> {
        let index = &self.storage.index;
        let mut wrong = Vec::new();
        for chunk in ids.chunks(MERGE_CHUNK) {
            let storage = self.storage.vector_storage.read();
            let as_stored = |&id: &u64| match storage.retrieve(id) {
                Ok(Some(vector)) => index.maps_vector(id, &vector),
                _ => false,
            };
            wrong.extend(chunk.iter().copied().filter(|id| !as_stored(id)));
            drop(storage);
        }
        wrong
    }

    /// This moment, if every row stored is in the index as it is stored, or
    /// mapped there to a node that waits to be linked: no write is running,
    /// and no queue holds a row.
    ///
    /// LOCK ORDER: as [`Self::snapshot_pending`].
    pub(crate) fn all_indexed(&self) -> Option<Idle> {
        // Before the queues: a write names its rows until a queue holds them.
        let idle = self.storage.storing.idle()?;
        self.snapshot_pending().ids.is_empty().then_some(idle)
    }

    /// Removes `ids` from the HNSW index only (`internal_bench::unindex`).
    #[cfg(any(test, feature = "internal-bench"))]
    pub(crate) fn remove_from_index_for_bench(&self, ids: &[u64]) {
        for &id in ids {
            self.storage.index.remove(id);
        }
    }

    /// Reads `chunk` from storage and inserts it, under one `vector_storage`
    /// read guard; settles what [`index_current`](Self::index_current)
    /// settles into `settled`, counts what it could not read into `kept`, and
    /// returns what the graph refused.
    fn index_chunk(
        &self,
        chunk: &[u64],
        dimension: usize,
        settled: &mut Vec<u64>,
        kept: &mut KeptIds,
    ) -> Refused {
        let storage = self.storage.vector_storage.read();
        #[cfg(feature = "internal-bench")]
        let held_since = std::time::Instant::now();
        let mut present = Vec::with_capacity(chunk.len());
        for &id in chunk {
            let read = storage.retrieve(id);
            #[cfg(test)]
            let read = merge_hooks::read(id, read);
            match read {
                Ok(Some(vector)) if vector.len() == dimension => present.push((id, vector)),
                Ok(Some(vector)) => {
                    tracing::error!(
                        "index_current: id {id} holds a {}-d vector in a {dimension}-d \
                         collection; left out of the index",
                        vector.len()
                    );
                    settled.push(id);
                }
                Ok(None) => {
                    // A write that indexed it after its delete left it there.
                    self.storage.index.remove(id);
                    settled.push(id);
                }
                Err(e) => kept.unread(&e),
            }
        }
        #[cfg(test)]
        merge_hooks::after_read();
        #[cfg(test)]
        let outcome = merge_hooks::insert(&present)
            .unwrap_or_else(|| self.storage.index.insert_batch_unless_indexed(&present));
        #[cfg(not(test))]
        let outcome = self.storage.index.insert_batch_unless_indexed(&present);
        #[cfg(feature = "internal-bench")]
        crate::internal_bench::note_merge_chunk_hold(held_since.elapsed());
        drop(storage);
        settled.extend(outcome.settled);
        Refused {
            ids: outcome.refused,
            error: outcome.error,
        }
    }
}

/// The ids of a batch the graph refused, and why.
struct Refused {
    ids: Vec<u64>,
    error: Option<crate::error::Error>,
}

/// The ids one [`Collection::index_current`] could not settle, counted, with
/// the first reason of each kind, so a merge reports them in one warning
/// rather than one per id.
#[derive(Default)]
struct KeptIds {
    unread: usize,
    first_unread: Option<String>,
    refused: usize,
    first_refusal: Option<String>,
}

impl KeptIds {
    fn unread(&mut self, error: &std::io::Error) {
        self.unread += 1;
        self.first_unread.get_or_insert_with(|| error.to_string());
    }

    fn refused(&mut self, refused: &Refused) {
        self.refused += refused.ids.len();
        if let (None, Some(error)) = (&self.first_refusal, &refused.error) {
            self.first_refusal = Some(error.to_string());
        }
    }

    fn report(&self, asked: usize) {
        if self.unread == 0 && self.refused == 0 {
            return;
        }
        tracing::warn!(
            unread = self.unread,
            refused = self.refused,
            "index_current: {} of {asked} ids kept queued for the next merge: {} unread \
             (first: {}), {} refused by the graph (first: {})",
            self.unread + self.refused,
            self.unread,
            self.first_unread.as_deref().unwrap_or("-"),
            self.refused,
            self.first_refusal.as_deref().unwrap_or("-"),
        );
    }
}

/// A test's hook into a merge, run once a chunk's vectors are read and before
/// they are inserted: where a delete or an upsert racing the merge would
/// land if the merge let go of storage in between.
#[cfg(test)]
#[path = "pending_merge_hooks.rs"]
pub(crate) mod merge_hooks;

#[cfg(test)]
#[path = "pending_counting_tests.rs"]
mod counting_tests;
