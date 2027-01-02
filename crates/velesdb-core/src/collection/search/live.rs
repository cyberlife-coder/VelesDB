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
//! `k` results, nor among the `budget` live candidates a filtered search
//! first asks the index for.
//!
//! How far a read goes is decided in one place ([`Nearest::ask_after`]). A
//! read restricted to a set the planner finds few enough to score whole
//! ([`Nearest::scanning`]) asks the index nothing: it scans its set.
//!
//! Any other read asks the index for `budget` candidates (`k` unfiltered, the
//! filter's oversampling filtered) and judged under the storage read guards.
//! While fewer than `k` are accepted, and the answer did not hold every
//! vector the read can reach ([`Reach`]: every stored one, or the members of
//! the set its search is restricted to), it is asked again — a filtered
//! read is answered with `min(k, matches)` rows, never cut at its first
//! budget (`docs/decisions/filtered-near-returns-every-match.md`) — however
//! short the answer was: an HNSW walk returns fewer candidates than asked
//! past the tombstones overwrites and deletes leave in its graph, which it
//! filters itself, so they never reach the read as dead candidates, and a
//! walk dying among them is no sign the index ran out; a walk restricted to
//! a small set — a selective filter's bitmap, an anchor set — reaches only
//! some of its members, and its short answer is no sign the set ran out
//! either.
//!
//! Each ask after the first is sized by what the previous answer measured
//! ([`Judged::needed`]: the depth at which its pass rate finds the rows
//! still missing), never blindly doubled, and the read switches to the
//! exact scan as soon as that ask would cost more than scanning what the
//! read can match ([`Nearest::next_ask`], [`Judged::scan_cost`]), past
//! [`MAX_ASK`] candidates or after [`MAX_ASKS`] asks. The scan
//! (`live_exact.rs`) reads only what the read can match — a restricted
//! read's set members, a filtered read's rows the filter passes, evaluated
//! first — scored on what storage holds now and walked best first with the
//! ranked admission (`collection/search/ranked.rs`): the exact `k` nearest
//! live rows the read accepts.

use super::pending::Merged;
use super::resolve::BestFirst;
use super::rewritten::{Current, RESTARTS};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::guardrails::ExecutedStrategyCell;
use crate::index::hnsw::index::IndexRowScores;
use crate::point::SearchResult;
use crate::scored_result::ScoredResult;
use crate::storage::answer_reads::payload_of;
use crate::storage::{LogPayloadStorage, MmapStorage, VectorStorage};

#[path = "live_exact.rs"]
mod exact;

/// The most candidates a vector read asks the index for when it asks again
/// past dead ones; beyond it the read scores every stored vector exactly.
/// The largest `LIMIT` a query takes: past it an index walk is no cheaper
/// than the scan.
pub(super) const MAX_ASK: usize = crate::collection::search::query::MAX_LIMIT;

/// The most times a vector read asks the index: past them the read scans
/// what it can match exactly. Each ask after the first is sized by the pass
/// rate the previous ones measured, so a read still short after this many
/// is one whose estimate keeps missing — a walk dying among tombstones, a
/// restricted walk reaching few of its set's members — and the scan, whose
/// cost the read can bound, answers it.
pub(super) const MAX_ASKS: usize = 4;

/// What one more index candidate costs the read against the scan, in rows
/// visited: the walk computes its distance and the read judges its payload,
/// where the filter-first scan reads each reachable row's payload once and
/// scores only the rows the filter passes.
const ASK_COST_PER_CANDIDATE: usize = 2;

/// The vectors a read's index search can reach: what an answer short of
/// what was asked is measured against, and what its exact scan scans.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Reach<'q> {
    /// Every stored vector: the search is not restricted.
    Stored,
    /// The members of the set the search is restricted to — a prefilter
    /// bitmap, an anchor set.
    Within(&'q roaring::RoaringBitmap),
}

impl Reach<'_> {
    /// Whether the index search returns `id`: a restricted one passes an id
    /// no bitmap can hold.
    fn admits(self, id: u64) -> bool {
        match self {
            Self::Stored => true,
            Self::Within(members) => u32::try_from(id).map_or(true, |id| members.contains(id)),
        }
    }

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
/// `budget` of candidates it asks the index for first (`k` when it accepts
/// every live row), the vectors its index search can reach, which score its
/// rows carry, and where it records that it fell back to the filter-first
/// scan (`EXPLAIN ANALYZE`).
#[derive(Debug, Clone, Copy)]
pub(super) struct Nearest<'q> {
    pub(super) query: &'q [f32],
    pub(super) metric: DistanceMetric,
    pub(super) k: usize,
    pub(super) budget: usize,
    pub(super) reach: Reach<'q>,
    /// Whether the read accepts only the rows a filter passes.
    filtered: bool,
    /// Whether the read scans what it can reach and asks the index nothing.
    scans: bool,
    /// The search gives its rows the graph's scores, so the exact scan does.
    graph_scores: bool,
    probe: Option<&'q ExecutedStrategyCell>,
}

impl<'q> Nearest<'q> {
    /// The `k` nearest live rows of `query`, every live row accepted.
    pub(super) fn rows(query: &'q [f32], metric: DistanceMetric, k: usize) -> Self {
        Self {
            filtered: false,
            ..Self::judging(query, metric, k, k)
        }
    }

    /// The `k` nearest live rows of `query` a filter accepts, the index
    /// asked for `budget` candidates first (never fewer than `k`).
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
            filtered: true,
            scans: false,
            graph_scores: false,
            probe: None,
        }
    }

    /// The same read, judging its rows by a filter: the index asked for
    /// `budget` candidates first (never fewer than `k`).
    pub(super) fn asking(self, budget: usize) -> Self {
        Self {
            budget: budget.max(self.k),
            filtered: true,
            ..self
        }
    }

    /// The same read, its index search restricted to the `members` of a
    /// set: an answer holding every stored one settles it, however short,
    /// and its exact scan scans them alone.
    pub(super) fn within(self, members: &'q roaring::RoaringBitmap) -> Self {
        Self {
            reach: Reach::Within(members),
            ..self
        }
    }

    /// The same read, every row it can reach scored exactly and no graph
    /// walked: for a set the planner's rule finds few enough to score whole
    /// (`exact_set.rs`). The read is then one ranking, whatever its `k`.
    pub(super) fn scanning(self) -> Self {
        Self {
            scans: true,
            ..self
        }
    }

    /// The same read, its rows scored by `scorer`: every row carries the
    /// score its index search gives it, one the exact scan reads included.
    pub(super) fn scored_by(self, scorer: IndexRowScores) -> Self {
        Self {
            graph_scores: scorer == IndexRowScores::Graph,
            ..self
        }
    }

    /// The same read, recording into `probe` the filter-first scan when it
    /// falls back to it ([`crate::velesql::FilterStrategy::FilterFirstExact`]).
    pub(super) fn recording(self, probe: Option<&'q ExecutedStrategyCell>) -> Self {
        Self { probe, ..self }
    }

    /// How many vectors the read's index search can reach, of the `stored`
    /// ones.
    pub(super) fn reachable(&self, stored: usize) -> usize {
        match self.reach {
            Reach::Stored => stored,
            Reach::Within(members) => usize::try_from(members.len())
                .unwrap_or(usize::MAX)
                .min(stored),
        }
    }

    /// How many candidates to ask the index for next, `None` to scan what
    /// the read can reach exactly: the one place that chooses between the
    /// two. Before any answer (`last` absent), the first budget, or the scan
    /// of a set few enough to score whole ([`Self::scanning`]); after an
    /// answer that left the read short, the depth it measured
    /// ([`Self::next_ask`]), or the scan past [`MAX_ASKS`] asks.
    fn ask_after(&self, last: Option<&ShortAnswer>) -> Option<usize> {
        match last {
            None => (!self.scans).then_some(self.budget),
            Some(last) if last.asks >= MAX_ASKS => None,
            Some(last) => self.next_ask(last.asked, last.needed, last.scan_cost),
        }
    }

    /// How many candidates to ask the index for after `asked` left the read
    /// short: the depth the last answer's pass rate says `k` needs
    /// ([`Judged::needed`]), at least `k` deeper than `asked` so every ask
    /// goes further — or `None`, the exact scan, when that ask passes
    /// [`MAX_ASK`] or costs more than the `scan` (the rows the read can
    /// reach plus those its filter is estimated to pass,
    /// [`Judged::scan_cost`]): a selectivity-based switch from the walk to
    /// the filter-first scan, made as soon as the measured rate predicts it.
    pub(super) fn next_ask(&self, asked: usize, needed: usize, scan: usize) -> Option<usize> {
        let next = needed.max(asked.saturating_add(self.k));
        (next <= MAX_ASK && next.saturating_mul(ASK_COST_PER_CANDIDATE) < scan).then_some(next)
    }
}

/// An answer of the index that left the read short: the ask it answered,
/// how many the read made so far, the depth its pass rate says the read
/// needs ([`Judged::needed`]) and what the exact scan would cost
/// ([`Judged::scan_cost`]).
struct ShortAnswer {
    asks: usize,
    asked: usize,
    needed: usize,
    scan_cost: usize,
}

/// What judging one answer of the index found, under one hold of the
/// storage read guards: the candidates accepted, best first, how many of them
/// count toward the page and how many that could were judged
/// ([`Merged::counts`]), and how many of the vectors the read can reach were
/// in the answer, live or expired.
struct Judged {
    accepted: Vec<(u64, f32)>,
    counted: usize,
    seen: usize,
    stored: usize,
}

impl Judged {
    /// Whether the answer settles the read: `k` accepted that count, or an
    /// answer holding every vector the read can reach of the `stored` ones
    /// ([`Nearest::reachable`]) — the index has no more to give.
    ///
    /// A short answer settles nothing. An HNSW walk returns fewer
    /// candidates than asked past the tombstones overwrites leave in its
    /// graph: it filters them itself, so the read never sees them as dead
    /// candidates, and the few rows it found — dead ones, or none at all —
    /// were taken for all the index held, and the read returned nothing
    /// while live rows matched. A walk restricted to a set settled the read
    /// on its own short answer: restricted to the 6 members of a selective
    /// filter's bitmap among 3 000 points, it reached 3 of them, and the
    /// read returned 3 rows for a `LIMIT 5`.
    ///
    /// Judging `budget` live candidates settles nothing either: the budget
    /// is the first ask, sized by an estimate of how many rows the filter
    /// passes. A filter passing fewer than estimated left the read short of
    /// `k` while matches remained — 2 of 5, or none, for a filter passing 6
    /// of 3 000 points — so a filtered read asks again until it has `k`, the
    /// index has no more to give, or the exact scan answers.
    fn settles(&self, want: &Nearest<'_>, stored: usize) -> bool {
        self.counted >= want.k || self.stored >= want.reachable(stored)
    }

    /// The depth the read needs at the rate this answer measured: the
    /// `seen` candidates judged, and as many more again per row still
    /// missing as the answer judged per row it accepted. An answer that
    /// accepted none rates the filter below one in `seen + 1`.
    fn needed(&self, want: &Nearest<'_>) -> usize {
        let missing = want.k.saturating_sub(self.counted);
        let more = match self.counted {
            0 => missing.saturating_mul(self.seen.saturating_add(1)),
            counted => missing.saturating_mul(self.seen).div_ceil(counted),
        };
        self.seen.saturating_add(more)
    }

    /// What the exact scan of the `reachable` rows costs, in rows visited:
    /// each one's payload read once, then the rows the filter is estimated
    /// to pass at this answer's rate scored ([`Nearest::next_ask`]).
    fn scan_cost(&self, reachable: usize) -> usize {
        let rate_num = self.counted.saturating_add(1);
        let rate_den = self.seen.saturating_add(1);
        let matches = reachable.saturating_mul(rate_num) / rate_den;
        reachable.saturating_add(matches.min(reachable))
    }
}

/// Judges the `rows` of `candidates` under the caller's storage guards: a
/// candidate without a vector or with an expired payload is dead and
/// skipped; a live one is kept when `accept` takes it — until `k` that count
/// are kept.
/// Every candidate the index returned is judged, however many live ones that
/// makes: a search merging pending points unfiltered returns more than it
/// asked for, and the filter may refuse those nearest.
// Keep the batch's candidate loop out of its specialized index-search callers.
#[inline(never)]
fn judge(
    rows: BestFirst,
    candidates: &Merged,
    want: &Nearest<'_>,
    accept: &impl Fn(u64, Option<&serde_json::Value>) -> bool,
    vector_storage: &MmapStorage,
    payload_storage: &LogPayloadStorage,
    now_secs: u64,
) -> Result<Judged> {
    let mut judged = Judged {
        accepted: Vec::new(),
        counted: 0,
        seen: 0,
        stored: 0,
    };
    let higher_is_better = want.metric.higher_is_better();
    for candidate in rows {
        if judged.counted >= want.k {
            break;
        }
        let counts = usize::from(candidates.counts(&candidate, higher_is_better));
        judged.seen += counts;
        if !vector_storage.contains(candidate.id) {
            continue;
        }
        judged.stored += usize::from(want.reach.holds(candidate.id));
        let payload = payload_of(payload_storage, candidate.id)?;
        if crate::expiry::is_expired(payload.as_ref(), now_secs) {
            continue;
        }
        if accept(candidate.id, payload.as_ref()) {
            judged.accepted.push((candidate.id, candidate.score));
            judged.counted += counts;
        }
    }
    judged.accepted.truncate(want.k);
    Ok(judged)
}

/// Projection of the same judged, live candidates. Only a row read copies vectors.
pub(super) trait LiveHit: Sized {
    fn score(&self) -> f32;
    fn finish(
        kept: Vec<(u64, f32)>,
        vectors: &MmapStorage,
        payloads: &LogPayloadStorage,
    ) -> Result<Vec<Self>>;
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
    ) -> Result<Vec<Self>> {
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

    fn finish(kept: Vec<(u64, f32)>, _: &MmapStorage, _: &LogPayloadStorage) -> Result<Vec<Self>> {
        Ok(kept.into_iter().map(Self::from).collect())
    }
}

impl Collection {
    /// The `k` nearest live rows `nearest(n)` finds, projected by `T` ([`Self::nearest_live_rows`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns; that of a row it judges and cannot read.
    pub(super) fn nearest_live<T: LiveHit>(
        &self,
        want: &Nearest<'_>,
        nearest: impl Fn(usize) -> Result<Merged>,
    ) -> Result<Vec<T>> {
        self.nearest_live_where(want, |_, _| true, nearest)
    }

    /// The `k` nearest live rows `accept` takes of those `nearest(n)` finds,
    /// projected by `T` ([`Self::nearest_live_rows`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns; that of a row it judges and cannot read.
    pub(super) fn nearest_live_where<T: LiveHit>(
        &self,
        want: &Nearest<'_>,
        accept: impl Fn(u64, Option<&serde_json::Value>) -> bool,
        nearest: impl Fn(usize) -> Result<Merged>,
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
    /// What `nearest` returns; that of a row it judges and cannot read.
    pub(super) fn nearest_live_ids(
        &self,
        want: &Nearest<'_>,
        nearest: impl Fn(usize) -> Result<Merged>,
    ) -> Result<Vec<ScoredResult>> {
        self.nearest_live(want, nearest)
    }

    /// The `k` nearest live rows `accept` takes of those `nearest(n)` finds,
    /// best first, handed to `finish` under the
    /// storage read guards they were judged under (module doc). `nearest(n)`
    /// asks the index for its `n` nearest candidates, the pending points
    /// merged; it is asked again for more while its answer leaves too few
    /// — a filter refusing them, dead candidates crowding it, a walk cut
    /// short ([`Judged::settles`]) — until [`Nearest::ask_after`] says the
    /// read scans what it can reach exactly ([`Self::exact_nearest_live`]).
    ///
    /// # Errors
    ///
    /// What `nearest` returns; that of a row it judges and cannot read.
    ///
    /// LOCK ORDER: what `nearest` takes, released; then vector_storage(2) →
    /// payload_storage(3), both read, per answer judged.
    pub(super) fn nearest_live_rows<T>(
        &self,
        want: &Nearest<'_>,
        accept: impl Fn(u64, Option<&serde_json::Value>) -> bool,
        nearest: impl Fn(usize) -> Result<Merged>,
        finish: impl Fn(Vec<(u64, f32)>, &MmapStorage, &LogPayloadStorage) -> Result<T>,
    ) -> Result<T> {
        let mut last: Option<ShortAnswer> = None;
        let mut restarts = 0..RESTARTS;
        while let Some(asked) = want.ask_after(last.as_ref()) {
            let mut candidates = nearest(asked)?;
            index_answered();
            let vector_storage = self.storage.vector_storage.read();
            let payload_storage = self.storage.payload_storage.read();
            let admits = |id| want.reach.admits(id);
            let current =
                self.bring_current(&mut candidates, want.query, admits, &vector_storage)?;
            if current == Current::MayLack {
                // The same ask again, of an index that holds what changed.
                match restarts.next() {
                    Some(_) => continue,
                    None => break,
                }
            }
            let rows = std::mem::take(&mut candidates.rows);
            let best_first = BestFirst::new(rows, asked, want.metric.higher_is_better());
            let now = crate::expiry::now_unix_secs();
            let judged = judge(
                best_first,
                &candidates,
                want,
                &accept,
                &vector_storage,
                &payload_storage,
                now,
            )?;
            if judged.settles(want, vector_storage.len()) {
                return finish(judged.accepted, &vector_storage, &payload_storage);
            }
            drop(payload_storage);
            drop(vector_storage);
            last = Some(ShortAnswer {
                asks: last.map_or(0, |last| last.asks) + 1,
                asked,
                needed: judged.needed(want),
                scan_cost: judged.scan_cost(want.reachable(self.vector_count())),
            });
        }
        self.exact_nearest_live(want, &accept, finish)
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
    INDEX_ASKS.with(|count| count.set(count.get() + 1));
    #[cfg(test)]
    if let Some(hook) = ON_ANSWER.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    /// How many answers of the index this thread's vector reads have judged.
    static INDEX_ASKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How many answers of the index this thread's vector reads have judged.
#[cfg(test)]
pub(super) fn index_asks() -> u32 {
    INDEX_ASKS.with(std::cell::Cell::get)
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
thread_local! {
    /// How many rows this thread's exact scans scored.
    static EXACT_SCORED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many rows this thread's exact scans have scored.
#[cfg(test)]
pub(super) fn exact_scored() -> usize {
    EXACT_SCORED.with(std::cell::Cell::get)
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "live_plan_tests.rs"]
mod plan_tests;

#[cfg(test)]
#[path = "live_page_tests.rs"]
mod page_tests;

#[cfg(test)]
#[path = "live_pending_tests.rs"]
mod pending_tests;

#[cfg(test)]
#[path = "live_rewrite_tests.rs"]
mod rewrite_tests;
