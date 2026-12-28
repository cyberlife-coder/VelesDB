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
use crate::collection::search::pending::PendingSnapshot;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::search::ranked::{guards_released, Admission, Ranked};
use crate::collection::search::rewritten::RESTARTS;
use crate::collection::types::Collection;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};
use crate::velesql::FilterStrategy;

/// How many rows the filter-first pass judges per hold of the storage
/// guards: a writer waits at most one chunk.
const MATCH_CHUNK: usize = 256;

/// Whether a read takes a row, given its id and payload.
type Accept<'a> = dyn Fn(u64, Option<&serde_json::Value>) -> bool + 'a;

/// An exact scan: the read, the rows it scores and what each must pass.
struct Scan<'s> {
    want: &'s Nearest<'s>,
    ids: &'s [u64],
    admission: Admission<fn(u64) -> bool, &'s Accept<'s>>,
}

impl Scan<'_> {
    fn ranked(&self, scored: Vec<(u64, f32)>) -> Ranked {
        Ranked::by_metric(scored, self.want.metric.higher_is_better())
    }
}

impl Collection {
    /// The exact `k` nearest live rows `accept` takes, among the rows the
    /// read can reach ([`Reach`]): those `accept` passes scored on what
    /// storage holds for them now, one chunk per hold of the vector guard
    /// ([`Self::score_current`]), then walked best first — a tie by
    /// ascending id — with the ranked admission, a batch of candidates per
    /// hold (`Collection::walk_admitted`), which judges each again as it
    /// admits it. A row of the page stored since it was scored makes the read
    /// score them again and rank them under one hold
    /// ([`Self::rank_under_one_hold`]). Under [`Nearest::scored_by`] the graph the rows carry its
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
        accept: &Accept<'_>,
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
        let scan = Scan {
            want,
            ids: &candidates,
            admission: Admission {
                rows: RowUniverse::Vectors,
                within: |_| true,
                accept,
            },
        };
        if let Some(page) = self.rank_by_batches(&scan, &finish) {
            return page;
        }
        let mut restarts = 0;
        loop {
            if let Some(page) = self.rank_under_one_hold(&scan, restarts >= RESTARTS, &finish) {
                return page;
            }
            restarts += 1;
        }
    }

    /// The page of `scan`, walked a batch of rows per hold of the storage
    /// guards; `None` when a row it kept was stored since it was scored, so
    /// another may belong in its place.
    fn rank_by_batches<T>(
        &self,
        scan: &Scan<'_>,
        finish: &impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> Option<T> {
        let (scored, snapshot) = self.score_scan(scan);
        self.walk_admitted(
            scan.ranked(scored),
            scan.want.k,
            &scan.admission,
            |kept, vectors, payloads, _| {
                let written = snapshot.seen().stored_since(vectors);
                let is_current = !kept.iter().any(|&(id, _)| written(id));
                is_current.then(|| finish(kept, vectors, payloads))
            },
        )
    }

    /// The page of `scan`, scored a chunk per hold, then ranked and judged
    /// under one: there the rows stored since they were scored are scored
    /// again, so none is misplaced nor left out. `None` when the change log
    /// no longer names them, unless `whole`: then every row is scored again
    /// under that hold.
    ///
    /// LOCK ORDER: as [`Self::exact_nearest_live`].
    fn rank_under_one_hold<T>(
        &self,
        scan: &Scan<'_>,
        whole: bool,
        finish: &impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> Option<T> {
        let (mut scored, snapshot) = self.score_scan(scan);
        guards_released();
        let vectors = self.storage.vector_storage.read();
        let payloads = self.storage.payload_storage.read();
        if !whole && !snapshot.seen().names_stored(&vectors) {
            return None;
        }
        let written = snapshot.seen().stored_since(&vectors);
        scored.retain(|&(id, _)| !written(id));
        let again = scan.ids.iter().copied().filter(|&id| written(id));
        scored.extend(again.filter_map(|id| {
            let score = self.stored_score(scan.want.query, id, &vectors)?;
            Some((id, score))
        }));
        let now = crate::collection::expiry::now_unix_secs();
        let admits = |&(id, _): &(u64, f32)| scan.admission.admits(id, &vectors, &payloads, now);
        let kept = scan.ranked(scored).filter(admits).take(scan.want.k);
        let page = finish(kept.collect(), &vectors, &payloads);
        drop(payloads);
        drop(vectors);
        Some(page)
    }

    /// The rows of `scan` scored on what storage holds, or as the graph
    /// scores them when the read asks for that, and where the scoring starts
    /// among the writes.
    fn score_scan(&self, scan: &Scan<'_>) -> (Vec<(u64, f32)>, PendingSnapshot) {
        let snapshot = self.snapshot_pending();
        let query = scan.want.query;
        let mut scored = self.score_current(query, scan.ids);
        if scan.want.graph_scores {
            scored = self.scored_by_graph(query, scored, &snapshot);
        }
        (scored.into_iter().map(Into::into).collect(), snapshot)
    }

    /// The ids of `ids` that store a vector, hold a live payload and that
    /// `accept` passes, judged a chunk per hold of the storage read guards.
    fn live_matches(&self, ids: &[u64], accept: &Accept<'_>) -> Vec<u64> {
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
