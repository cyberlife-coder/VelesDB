//! The one expiry rule of a vector read: the rows it ranks are live ones.
//!
//! A deleted row leaves the index lazily and a TTL-expired one stays in
//! every store until a sweep removes it, so the index's nearest candidates
//! can be rows no read returns. Every vector read surface — the `search`
//! family, `search_ids`, the filtered search (and through it `NEAR … AND`
//! a filter, a filtered hybrid's vector branch, a multi-query's filtered
//! branches), the batch searches, a multi-query's branches, an anchored
//! search — ranks through [`Collection::nearest_live_rows`], so it answers
//! as the collection would once every expired row had been swept: a dead
//! candidate (no vector, or an expired payload) takes no place among the
//! `k` results.
//!
//! The index is first asked for `budget` candidates (`k` unfiltered, the
//! filter's oversampling filtered), judged under the storage read guards.
//! While fewer than `k` are accepted, and the answer did not hold every
//! vector the read can reach ([`Reach`]: every stored one, or the members of
//! the set its search is restricted to), it is asked again for twice as
//! many — however short the answer was, and however many live rows it held:
//! a filter can refuse every row near the query, and an HNSW walk returns
//! fewer candidates than asked past the tombstones overwrites and deletes
//! leave in its graph, or far from the members of its set. None of those is
//! a sign that fewer than `k` rows match. That doubling is bounded
//! ([`Nearest::next_ask`]): once it would pass [`MAX_ASK`] or reach the
//! number of vectors the read can reach — where an index walk visits most
//! of them anyway — the read scores every vector it can reach exactly
//! instead ([`Collection::score_current`], one chunk per hold of the vector
//! guard) and walks them best first with the ranked admission
//! (`collection/search/ranked.rs`): the exact `k` nearest live rows the
//! read accepts, at `O(n)` memory for the scores, never for the vectors. So
//! a read returns `k` rows, or every row it accepts.

use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::search::ranked::{Admission, Ranked};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::index::hnsw::index::IndexRowScores;
use crate::point::SearchResult;
use crate::scored_result::ScoredResult;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};

/// The most candidates a vector read asks the index for when it asks again;
/// beyond it the read scores every vector it can reach exactly.
/// The largest `LIMIT` a query takes: past it an index walk is no cheaper
/// than the scan.
pub(super) const MAX_ASK: usize = crate::collection::search::query::MAX_LIMIT;

/// The vectors a read's index search can reach: what an answer short of
/// what was asked is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach<'q> {
    /// Every stored vector: the search is not restricted.
    Stored,
    /// The members of the set the search is restricted to: a prefilter
    /// bitmap, an anchor set.
    Within(&'q roaring::RoaringBitmap),
}

impl Reach<'_> {
    /// Whether the search is meant to reach `id`. A restricted index search
    /// passes an id no bitmap can hold (over `u32::MAX`) unread: it is no
    /// member, and counting it as one would settle a read early.
    fn holds(self, id: u64) -> bool {
        match self {
            Self::Stored => true,
            Self::Within(members) => u32::try_from(id).is_ok_and(|id| members.contains(id)),
        }
    }
}

/// What a vector read asks for: the `k` nearest live rows it accepts, the
/// `budget` candidates it first asks the index for (`k` when it accepts
/// every live row), and the vectors its index search can reach.
#[derive(Debug, Clone, Copy)]
pub(super) struct Nearest<'q> {
    pub(super) query: &'q [f32],
    pub(super) metric: DistanceMetric,
    pub(super) k: usize,
    pub(super) budget: usize,
    pub(super) reach: Reach<'q>,
    /// The search gives its rows the graph's scores, so the exact scan does.
    pub(super) graph_scores: bool,
}

impl<'q> Nearest<'q> {
    /// The `k` nearest live rows of `query`, every live row accepted.
    pub(super) fn rows(query: &'q [f32], metric: DistanceMetric, k: usize) -> Self {
        Self::judging(query, metric, k, k)
    }

    /// The `k` nearest live rows of `query` a filter accepts, the index
    /// first asked for `budget` candidates (never fewer than `k`).
    pub(super) fn judging(
        query: &'q [f32],
        metric: DistanceMetric,
        k: usize,
        budget: usize,
    ) -> Self {
        Self {
            query,
            metric,
            k,
            budget: budget.max(k),
            reach: Reach::Stored,
            graph_scores: false,
        }
    }

    /// The same read, its index search restricted to `members`: an answer
    /// holding every stored one settles it, however short.
    pub(super) fn within(self, members: &'q roaring::RoaringBitmap) -> Self {
        Self {
            reach: Reach::Within(members),
            ..self
        }
    }

    /// The same read, its rows scored by `scorer`: every row carries the
    /// score its index search gives it, one read exactly included.
    pub(super) fn scored_by(self, scorer: IndexRowScores) -> Self {
        Self {
            graph_scores: scorer == IndexRowScores::Graph,
            ..self
        }
    }

    /// How many vectors the read's index search can reach, of the `stored`
    /// ones.
    pub(super) fn reachable(&self, stored: usize) -> usize {
        match self.reach {
            Reach::Stored => stored,
            Reach::Within(members) => {
                usize::try_from(members.len()).map_or(stored, |members| members.min(stored))
            }
        }
    }

    /// How many candidates to ask the index for after `asked` left too few:
    /// twice as many, unless that passes [`MAX_ASK`] or reaches the
    /// `reachable` vectors — `None`, the exact scan.
    pub(super) fn next_ask(asked: usize, reachable: usize) -> Option<usize> {
        let next = asked.saturating_mul(2);
        (next <= MAX_ASK && next < reachable).then_some(next)
    }
}

/// What judging one answer of the index found, under one hold of the
/// storage read guards: the candidates accepted, and how many of the
/// vectors the read can reach it held, live or expired.
struct Judged {
    accepted: Vec<(u64, f32)>,
    stored: usize,
}

impl Judged {
    /// Whether the answer settles the read: `k` accepted, or an answer
    /// holding every vector the read can reach of the `stored` ones
    /// ([`Nearest::reachable`]) — the index has no more to give.
    ///
    /// Any other answer settles nothing, however many live rows it holds and
    /// however short of what was asked it is: the budget is a guess at how
    /// many rows the filter refuses, and a walk ends among tombstones or far
    /// from the members of its set. Read as the end of the matching rows,
    /// such an answer returned a short page, or none, while live rows
    /// matched.
    fn settles(&self, want: &Nearest<'_>, stored: usize) -> bool {
        self.accepted.len() >= want.k || self.stored >= want.reachable(stored)
    }
}

/// Judges `candidates`, best first, under the caller's storage guards: a
/// candidate without a vector or with an expired payload is dead and
/// skipped; a live one is kept when `accept` takes it — until `k` are kept.
/// Every candidate the index returned is judged: a search merging pending
/// points unfiltered returns more than it asked for, and the filter may
/// refuse those nearest.
// Keep the batch's candidate loop out of its specialized index-search callers.
#[inline(never)]
fn judge(
    candidates: &[ScoredResult],
    want: &Nearest<'_>,
    accept: &impl Fn(u64, Option<&serde_json::Value>) -> bool,
    vector_storage: &MmapStorage,
    payload_storage: &LogPayloadStorage,
    now_secs: u64,
) -> Judged {
    let mut judged = Judged {
        accepted: Vec::new(),
        stored: 0,
    };
    for candidate in candidates {
        if judged.accepted.len() >= want.k {
            break;
        }
        if !vector_storage.contains(candidate.id) {
            continue;
        }
        judged.stored += usize::from(want.reach.holds(candidate.id));
        let payload = payload_storage.retrieve(candidate.id).ok().flatten();
        if crate::collection::expiry::is_payload_expired(payload.as_ref(), now_secs) {
            continue;
        }
        if accept(candidate.id, payload.as_ref()) {
            judged.accepted.push((candidate.id, candidate.score));
        }
    }
    judged
}

/// Projection of the same judged, live candidates. Only a row read copies vectors.
pub(super) trait LiveHit: Sized {
    fn score(&self) -> f32;
    fn finish(
        kept: Vec<(u64, f32)>,
        vectors: &MmapStorage,
        payloads: &LogPayloadStorage,
    ) -> Vec<Self>;
    fn tag(_hits: &mut [Self]) {}
}

impl LiveHit for SearchResult {
    fn score(&self) -> f32 {
        self.score
    }

    fn finish(
        kept: Vec<(u64, f32)>,
        vectors: &MmapStorage,
        payloads: &LogPayloadStorage,
    ) -> Vec<Self> {
        super::resolve::hydrate_rows(kept, vectors, payloads)
    }

    fn tag(hits: &mut [Self]) {
        super::tag_vector_component_scores(hits);
    }
}

impl LiveHit for ScoredResult {
    fn score(&self) -> f32 {
        self.score
    }

    fn finish(kept: Vec<(u64, f32)>, _: &MmapStorage, _: &LogPayloadStorage) -> Vec<Self> {
        kept.into_iter().map(Self::from).collect()
    }
}

impl Collection {
    /// The `k` nearest live rows `nearest(n)` finds, projected by `T` ([`Self::nearest_live_rows`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns.
    pub(super) fn nearest_live<T: LiveHit>(
        &self,
        want: &Nearest<'_>,
        nearest: impl Fn(usize) -> Result<Vec<ScoredResult>>,
    ) -> Result<Vec<T>> {
        self.nearest_live_where(want, |_, _| true, nearest)
    }

    /// The `k` nearest live rows `accept` takes of those `nearest(n)` finds,
    /// projected by `T` ([`Self::nearest_live_rows`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns.
    pub(super) fn nearest_live_where<T: LiveHit>(
        &self,
        want: &Nearest<'_>,
        accept: impl Fn(u64, Option<&serde_json::Value>) -> bool,
        nearest: impl Fn(usize) -> Result<Vec<ScoredResult>>,
    ) -> Result<Vec<T>> {
        let mut results = self.nearest_live_rows(want, accept, nearest, T::finish)?;
        T::tag(&mut results);
        Ok(results)
    }

    /// The ids and scores of the `k` nearest live rows `nearest(n)` finds
    /// ([`Self::nearest_live_rows`]): no vector is copied.
    ///
    /// # Errors
    ///
    /// What `nearest` returns.
    pub(super) fn nearest_live_ids(
        &self,
        want: &Nearest<'_>,
        nearest: impl Fn(usize) -> Result<Vec<ScoredResult>>,
    ) -> Result<Vec<ScoredResult>> {
        self.nearest_live(want, nearest)
    }

    /// The `k` nearest live rows `accept` takes of those `nearest(n)` finds,
    /// best first, handed to `finish` under the storage read guards they were
    /// judged under (module doc). `nearest(n)` asks the index for its `n`
    /// nearest candidates, the pending points merged; it is asked again for
    /// more while its answer leaves too few — a filter refusing them, dead
    /// candidates crowding it, a walk cut short ([`Judged::settles`]) — and
    /// past [`Nearest::next_ask`]'s bound the read scans every vector it can
    /// reach exactly ([`Self::exact_nearest_live`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns.
    ///
    /// LOCK ORDER: what `nearest` takes, released; then vector_storage(2) →
    /// payload_storage(3), both read, per answer judged.
    pub(super) fn nearest_live_rows<T>(
        &self,
        want: &Nearest<'_>,
        accept: impl Fn(u64, Option<&serde_json::Value>) -> bool,
        nearest: impl Fn(usize) -> Result<Vec<ScoredResult>>,
        finish: impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> Result<T> {
        let mut asked = want.budget;
        loop {
            let mut candidates = nearest(asked)?;
            index_answered();
            super::resolve::sort_scored_by_metric(&mut candidates, want.metric.higher_is_better());
            let vector_storage = self.storage.vector_storage.read();
            let payload_storage = self.storage.payload_storage.read();
            let now = crate::collection::expiry::now_unix_secs();
            let judged = judge(
                &candidates,
                want,
                &accept,
                &vector_storage,
                &payload_storage,
                now,
            );
            if judged.settles(want, vector_storage.len()) {
                return Ok(finish(judged.accepted, &vector_storage, &payload_storage));
            }
            drop(payload_storage);
            drop(vector_storage);
            match Nearest::next_ask(asked, want.reachable(self.vector_count())) {
                Some(next) => asked = next,
                None => return Ok(self.exact_nearest_live(want, &accept, finish)),
            }
        }
    }

    /// The exact `k` nearest live rows `accept` takes: every vector the read
    /// can reach scored on what storage holds for it now, one chunk per hold
    /// of the vector guard ([`Self::score_current`]), then walked best first
    /// — a tie by ascending id — with the ranked admission, a batch of
    /// candidates per hold (`Collection::walk_admitted`). What a vector read
    /// falls back to once the index's answers left too few past
    /// [`Nearest::next_ask`]'s bound.
    ///
    /// LOCK ORDER: vector_storage(2), read, released; then the index's own,
    /// released, when the read's rows carry the graph's scores; then as
    /// `Collection::walk_admitted`.
    // Keep the exhaustive fallback out of each specialized ANN search path.
    #[inline(never)]
    fn exact_nearest_live<T>(
        &self,
        want: &Nearest<'_>,
        accept: &dyn Fn(u64, Option<&serde_json::Value>) -> bool,
        finish: impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> T,
    ) -> T {
        #[cfg(test)]
        EXACT_SCANS.with(|count| count.set(count.get() + 1));
        let ids = match want.reach {
            Reach::Stored => self.storage.vector_storage.read().ids(),
            Reach::Within(members) => members.iter().map(u64::from).collect(),
        };
        let mut scored = self.score_current(want.query, &ids);
        if want.graph_scores {
            scored = self.scored_by_graph(want.query, scored);
        }
        let scored = scored.into_iter().map(Into::into).collect();
        let ranked = Ranked::by_metric(scored, want.metric.higher_is_better());
        let admission = Admission {
            rows: RowUniverse::Vectors,
            within: |_| true,
            accept,
        };
        self.walk_admitted(ranked, want.k, &admission, |kept, vectors, payloads, _| {
            finish(kept, vectors, payloads)
        })
    }
}

#[cfg(test)]
thread_local! {
    /// Run once, the next time a vector read on this thread has the index's
    /// answer and holds no storage guard ([`on_index_answered`]).
    static ON_ANSWER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs `hook` once, the next time a vector read on this thread has the
/// index's answer, before it takes the storage guards to judge it.
#[cfg(test)]
pub(super) fn on_index_answered(hook: impl FnOnce() + 'static) {
    ON_ANSWER.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// The index answered and no guard is held: a test's hook runs here.
fn index_answered() {
    #[cfg(test)]
    if let Some(hook) = ON_ANSWER.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    /// How many exact scans this thread's vector reads fell back to.
    static EXACT_SCANS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How many exact scans this thread's vector reads have fallen back to.
#[cfg(test)]
pub(super) fn exact_scans() -> u32 {
    EXACT_SCANS.with(std::cell::Cell::get)
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "live_page_tests.rs"]
mod page_tests;
