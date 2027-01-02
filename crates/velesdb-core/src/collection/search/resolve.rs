//! Shared result resolution helpers for search methods.
//!
//! Eliminates duplicated point hydration logic (fetching vector + payload
//! from storage and building `SearchResult`) across vector, text, batch,
//! and sparse search modules.
//!
//! These helpers are ready for adoption by search submodules.
//! Currently tested directly; callers will migrate in a follow-up.

use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::expiry::{is_expired, now_unix_secs};
use crate::point::{Point, SearchResult};
use crate::scored_result::ScoredResult;
use crate::storage::answer_reads::{payload_of, vector_of};
use crate::storage::{PayloadStorage, VectorStorage};

/// Hydrates, in `pairs` order, the first `limit` points that are rows of
/// `universe`, are not TTL-expired at `now_secs` and that `accept` takes.
/// `accept` sees the point's id and its payload (`None` when the point has
/// none), so a filter built from `VelesQL` can read its `id` column.
///
/// A vector ranking passes the vectors' universe (`RowScope::Embedded`): a
/// candidate without a vector is no row of it. A text search passes the
/// collection's rows (`RowScope::All`), so a metadata row or a graph node
/// without an embedding is hydrated with an empty `vector`, as SELECT reads
/// it.
///
/// A point's payload is read and judged before its vector is copied, so a
/// filtered search copies the vectors of the `limit` points it returns, not
/// of every candidate it rejects.
///
/// # Errors
///
/// That of a row it reads and cannot (`storage::answer_reads`).
pub(crate) fn hydrate_accepted(
    pairs: impl IntoIterator<Item = (u64, f32)>,
    limit: usize,
    now_secs: u64,
    universe: RowUniverse,
    vector_storage: &dyn VectorStorage,
    payload_storage: &dyn PayloadStorage,
    accept: impl Fn(u64, Option<&serde_json::Value>) -> bool,
) -> Result<Vec<SearchResult>> {
    let mut results = Vec::new();
    for (id, score) in pairs {
        if results.len() >= limit {
            break;
        }
        let payload = payload_of(payload_storage, id)?;
        if is_expired(payload.as_ref(), now_secs) || !accept(id, payload.as_ref()) {
            continue;
        }
        let vector = vector_of(vector_storage, id)?;
        if !universe.admits(vector.is_some(), payload.is_some()) {
            continue;
        }
        let point = Point {
            id,
            vector: vector.unwrap_or_default(),
            payload,
            sparse_vectors: None,
        };
        results.push(SearchResult::new(point, score));
    }
    Ok(results)
}

/// Hydrates `rows`, in order, as SELECT reads them: rows the caller admitted
/// under the storage guards it passes, so none is judged again — a row
/// without a vector (a metadata row, a graph node without an embedding)
/// gets an empty one. What a ranked walk hands back
/// (`Collection::ranked_hits`).
///
/// # Errors
///
/// As [`hydrate_accepted`].
pub(crate) fn hydrate_rows(
    rows: Vec<(u64, f32)>,
    vector_storage: &dyn VectorStorage,
    payload_storage: &dyn PayloadStorage,
) -> Result<Vec<SearchResult>> {
    rows.into_iter()
        .map(|(id, score)| {
            let point = Point {
                id,
                vector: vector_of(vector_storage, id)?.unwrap_or_default(),
                payload: payload_of(payload_storage, id)?,
                sparse_vectors: None,
            };
            Ok(SearchResult::new(point, score))
        })
        .collect()
}

impl Collection {
    /// Hydrates, in `pairs` order, the first `limit` that are rows of
    /// `universe` and not TTL-expired, as SELECT reads them: one deleted or
    /// expired since it was ranked is skipped before the `limit` is counted,
    /// so the next one takes its place, never returned empty. What every
    /// fused ranking resolves by — a multi-query search's, a dense+sparse
    /// hybrid's.
    ///
    /// # Errors
    ///
    /// As [`hydrate_accepted`].
    ///
    /// LOCK ORDER: vector_storage(2) → payload_storage(3), both read.
    pub(crate) fn first_rows(
        &self,
        pairs: impl IntoIterator<Item = (u64, f32)>,
        limit: usize,
        universe: RowUniverse,
    ) -> Result<Vec<SearchResult>> {
        let vector_storage = self.storage.vector_storage.read();
        let payload_storage = self.storage.payload_storage.read();
        hydrate_accepted(
            pairs,
            limit,
            now_unix_secs(),
            universe,
            &*vector_storage,
            &*payload_storage,
            |_, _| true,
        )
    }
}

/// Sorts `ScoredResult` values best first by the metric's direction, a
/// score tie by ascending id ([`ScoredResult::rank`]): one total order, so
/// every page cut from a ranking — at any `OFFSET` — is a window of it, and
/// a tie never moves a row from one page to the next.
pub(crate) fn sort_scored_by_metric(results: &mut [ScoredResult], higher_is_better: bool) {
    results.sort_unstable_by(|a, b| a.rank(b, higher_is_better));
}

/// Scored rows handed over best first, in the order of
/// [`sort_scored_by_metric`]. They are sorted a stretch at a time: a read
/// that takes ten of ten thousand does not sort the rest.
pub(crate) struct BestFirst {
    rows: Vec<ScoredResult>,
    /// How many of `rows` were handed over, and how many are in their place.
    given: usize,
    sorted: usize,
    /// How many rows the next stretch sorts; each is twice the one before.
    stretch: usize,
    higher_is_better: bool,
}

impl BestFirst {
    /// `rows`, of which the caller expects to take about `expected`.
    pub(crate) fn new(rows: Vec<ScoredResult>, expected: usize, higher_is_better: bool) -> Self {
        Self {
            rows,
            given: 0,
            sorted: 0,
            stretch: expected.max(1),
            higher_is_better,
        }
    }

    /// Puts the next stretch of rows in its place.
    fn sort_more(&mut self) {
        let rest = &mut self.rows[self.sorted..];
        let stretch = self.stretch.min(rest.len());
        if stretch < rest.len() {
            let higher_is_better = self.higher_is_better;
            rest.select_nth_unstable_by(stretch, |a, b| a.rank(b, higher_is_better));
        }
        sort_scored_by_metric(&mut rest[..stretch], self.higher_is_better);
        self.sorted += stretch;
        self.stretch = self.stretch.saturating_mul(2);
    }
}

impl Iterator for BestFirst {
    type Item = ScoredResult;

    fn next(&mut self) -> Option<ScoredResult> {
        if self.given == self.sorted {
            self.sort_more();
        }
        let row = self.rows.get(self.given).copied()?;
        self.given += 1;
        Some(row)
    }
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;
