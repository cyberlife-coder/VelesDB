//! The exact answer a vector read falls back to (`super`'s module docs):
//! the rows it can match, scanned and scored exactly.
//!
//! The scan never reads past what the read can match. A read restricted to
//! a set — a prefilter bitmap, an anchor set — scans the set's members alone
//! (`O(|set|)`). A filtered read evaluates its filter first, one chunk of
//! rows per hold of the storage guards, and scores only the rows it passes:
//! the scoring cost is bounded by the matches, and the payload pass is the
//! inherent cost of a filter no secondary index answers (a secondary index
//! on the filtered field turns it into a bitmap, the restricted read).

use super::{Nearest, Reach};
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::search::ranked::{Admission, Ranked};
use crate::collection::search::rewritten::RESTARTS;
use crate::collection::types::Collection;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};
use crate::velesql::FilterStrategy;

/// How many rows the filter-first pass judges per hold of the storage
/// guards: a writer waits at most one chunk.
const MATCH_CHUNK: usize = 256;

impl Collection {
    /// The exact `k` nearest live rows `accept` takes, among the rows the
    /// read can reach ([`Reach`]): those `accept` passes scored on what
    /// storage holds for them now, one chunk per hold of the vector guard
    /// ([`Self::score_current`]), then walked best first — a tie by
    /// ascending id — with the ranked admission, a batch of candidates per
    /// hold (`Collection::walk_admitted`), which judges each again as it
    /// admits it. Under [`Nearest::scored_by`] the graph the rows carry its
    /// score instead. What a vector read runs when [`Nearest::ask_after`]
    /// says to scan: at once for a set few enough to score whole, else once
    /// its index answers left it short, which a filtered read records as
    /// [`FilterStrategy::FilterFirstExact`].
    ///
    /// LOCK ORDER: vector_storage(2) → payload_storage(3), both read, per
    /// chunk judged, released; vector_storage(2), read, per chunk scored,
    /// released; the index's own, released, for the graph's scores; then as
    /// `Collection::walk_admitted`.
    // Keep the exhaustive fallback out of each specialized ANN search path.
    #[inline(never)]
    pub(super) fn exact_nearest_live<T>(
        &self,
        want: &Nearest<'_>,
        accept: &dyn Fn(u64, Option<&serde_json::Value>) -> bool,
        finish: impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> T {
        #[cfg(test)]
        super::EXACT_SCANS.with(|count| count.set(count.get() + 1));
        let reachable = match want.reach {
            Reach::Stored => self.storage.vector_storage.read().ids(),
            Reach::Within(members) => members.iter().map(u64::from).collect(),
        };
        let candidates = if want.filtered {
            if let Some(probe) = want.probe.filter(|_| !want.scans) {
                probe.record(FilterStrategy::FilterFirstExact);
            }
            self.live_matches(&reachable, accept)
        } else {
            reachable
        };
        #[cfg(test)]
        super::EXACT_SCORED.with(|count| count.set(count.get() + candidates.len()));
        let mut restarts = 0;
        loop {
            let last = restarts >= RESTARTS;
            if let Some(page) = self.rank_exactly(want, &candidates, accept, last, &finish) {
                return page;
            }
            restarts += 1;
        }
    }

    /// The `k` nearest of `ids`, scored then walked; `None` when a row kept
    /// was written in between, so another row may belong in its place. The
    /// `last` time, such a row stays, ranked on the vector storage holds.
    fn rank_exactly<T>(
        &self,
        want: &Nearest<'_>,
        ids: &[u64],
        accept: &dyn Fn(u64, Option<&serde_json::Value>) -> bool,
        last: bool,
        finish: &impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> Option<T> {
        let snapshot = self.snapshot_pending();
        let mut scored = self.score_current(want.query, ids);
        if want.graph_scores {
            scored = self.scored_by_graph(want.query, scored, &snapshot);
        }
        let scored = scored.into_iter().map(Into::into).collect();
        let ranked = Ranked::by_metric(scored, want.metric.higher_is_better());
        let admission = Admission {
            rows: RowUniverse::Vectors,
            within: |_| true,
            accept,
        };
        self.walk_admitted(
            ranked,
            want.k,
            &admission,
            |mut kept, vectors, payloads, _| {
                let written = snapshot.seen().stored_since(vectors);
                if kept.iter().any(|&(id, _)| written(id)) {
                    if !last {
                        return None;
                    }
                    for (id, score) in kept.iter_mut().filter(|&&mut (id, _)| written(id)) {
                        let now = self.stored_score(want.query, *id, vectors);
                        *score = now.unwrap_or(*score);
                    }
                    let better = want.metric.higher_is_better();
                    kept.sort_by(|a, b| crate::distance::rank_scores(a.1, b.1, better));
                }
                Some(finish(kept, vectors, payloads))
            },
        )
    }

    /// The ids of `ids` that store a vector, hold a live payload and that
    /// `accept` passes, judged a chunk per hold of the storage read guards.
    fn live_matches(
        &self,
        ids: &[u64],
        accept: &dyn Fn(u64, Option<&serde_json::Value>) -> bool,
    ) -> Vec<u64> {
        let now = crate::collection::expiry::now_unix_secs();
        let mut matches = Vec::new();
        for chunk in ids.chunks(MATCH_CHUNK) {
            let vectors = self.storage.vector_storage.read();
            let payloads = self.storage.payload_storage.read();
            let passed: Vec<u64> = chunk
                .iter()
                .copied()
                .filter(|&id| {
                    vectors.contains(id) && {
                        let payload = payloads.retrieve(id).ok().flatten();
                        !crate::collection::expiry::is_payload_expired(payload.as_ref(), now)
                            && accept(id, payload.as_ref())
                    }
                })
                .collect();
            drop(payloads);
            drop(vectors);
            matches.extend(passed);
        }
        matches
    }
}
