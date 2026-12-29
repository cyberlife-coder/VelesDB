//! A MATCH whose rows are ranked by a vector: the request's own
//! (`execute_match_with_similarity`, REST `/match` with a `vector`) or the
//! `vector NEAR` of its `WHERE` (`crate::velesql::match_near`).
//!
//! Both score every node the pattern matches by that node's own vector, in
//! the collection's metric, best first. Nothing is served from the vector
//! index: the walk reads every matching row (`RowOrder::Rescored`), bounded
//! by the cardinality guard-rail, which refuses the first row past it
//! (`VELES-027`).

use super::{MatchCall, MatchResult, MatchStorageGuards, RowOrder, StartNodes};
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::storage::VectorStorage as _;
use crate::validation::validate_dimension_match;

/// One ranked MATCH: what to walk, and the vector that scores its rows.
pub(in crate::collection::search::query) struct RankedMatch<'a> {
    /// The MATCH whose rows are ranked.
    pub(in crate::collection::search::query) call: MatchCall<'a>,
    /// Scores each row's node vector.
    pub(in crate::collection::search::query) query_vector: &'a [f32],
    /// Keeps the rows at least this similar (REST `/match`'s threshold).
    pub(in crate::collection::search::query) threshold: Option<f32>,
}

impl Collection {
    /// What `then` makes of the rows of a MATCH whose `WHERE` ranks them by a
    /// `vector NEAR`, best first: `None` when the `WHERE` holds no `NEAR`, so
    /// the caller walks the clause.
    ///
    /// # Errors
    ///
    /// `VELES-010` carrying `V021` for a vector predicate a MATCH cannot run,
    /// a parameter error for a `NEAR` vector that is unbound or not a
    /// vector, a dimension mismatch, and the walk's own errors.
    pub(in crate::collection::search::query) fn match_near_ranked<T>(
        &self,
        call: &MatchCall<'_>,
        then: impl FnOnce(Vec<MatchResult>, &MatchStorageGuards<'_>) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(near) = crate::velesql::match_near(call.clause).map_err(Error::from)? else {
            return Ok(None);
        };
        let query_vector = crate::velesql::bind_vector(near, call.params)?;
        self.check_match_query_vectors(call.clause, call.params, Some(&query_vector))?;
        let ranked = RankedMatch {
            call: *call,
            query_vector: &query_vector,
            threshold: None,
        };
        self.match_rows_ranked(&ranked, then).map(Some)
    }

    /// Walks the pattern, scores every row, and hands `then` the rows best
    /// first, under the guards they were read by ([`Self::walk_then`]).
    ///
    /// # Errors
    ///
    /// A dimension mismatch, a guard-rail violation, a storage error, or
    /// `then`'s own.
    pub(in crate::collection::search::query) fn match_rows_ranked<T>(
        &self,
        ranked: &RankedMatch<'_>,
        then: impl FnOnce(Vec<MatchResult>, &MatchStorageGuards<'_>) -> Result<T>,
    ) -> Result<T> {
        let dimension = self.storage.config.read().dimension;
        // The score sort reorders the rows, so the walk reads every one of
        // them instead of stopping at LIMIT.
        self.walk_then(
            &ranked.call,
            StartNodes::Scan,
            RowOrder::Rescored,
            |rows, guards| {
                let mut scored = self.score_ranked_rows(rows, ranked, dimension, guards)?;
                Self::sort_by_score(&mut scored, guards.metric.higher_is_better());
                then(scored, guards)
            },
        )
    }

    /// Scores each row's node against the query vector, drops the rows the
    /// threshold refuses or whose node holds no vector, and projects RETURN
    /// with the score.
    fn score_ranked_rows(
        &self,
        rows: Vec<MatchResult>,
        ranked: &RankedMatch<'_>,
        dimension: usize,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<Vec<MatchResult>> {
        let metric = guards.metric;
        let mut scored = Vec::new();
        for mut row in rows {
            let Ok(Some(node_vector)) = guards.vector_guard.retrieve(row.node_id) else {
                continue;
            };
            validate_dimension_match(dimension, node_vector.len())?;
            let score = metric.score_as_stored(ranked.query_vector, &node_vector);
            if !crate::velesql::match_threshold_keeps(
                ranked.threshold,
                score,
                metric.higher_is_better(),
            ) {
                continue;
            }
            row.score = Some(score);
            row.projected = self.project_properties_with_score(
                &row.bindings,
                &row.edge_bindings,
                &row.edge_paths,
                &ranked.call.clause.return_clause,
                Some(score),
                &guards.payload_memo,
            );
            scored.push(row);
        }
        Ok(scored)
    }
}

#[cfg(test)]
#[path = "near_tests.rs"]
mod tests;
