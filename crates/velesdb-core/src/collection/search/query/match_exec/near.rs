//! A MATCH whose rows are ranked by a vector: the request's own
//! (`execute_match_with_similarity`, REST `/match` with a `vector`) or the
//! `vector NEAR` of its `WHERE` (`crate::velesql::match_near`).
//!
//! Both score every node the pattern matches by that node's own vector, in
//! the collection's metric, best first. Nothing is served from the vector
//! index: the walk reads every matching row (`RowOrder::Rescored`), bounded
//! by the cardinality guard-rail, which refuses the first row past it
//! (`VELES-027`).

use std::collections::HashMap;

use super::{MatchReads, MatchResult, MatchSources, PayloadMemo, RowOrder};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::{Error, Result};
use crate::guardrails::QueryContext;
use crate::storage::VectorStorage as _;
use crate::validation::validate_dimension_match;
use crate::velesql::MatchClause;

/// One ranked MATCH: what to walk, the vector that scores its rows, and what
/// bounds the walk.
pub(in crate::collection::search::query) struct RankedMatch<'a> {
    /// The clause whose pattern is walked.
    pub(in crate::collection::search::query) clause: &'a MatchClause,
    /// Scores each row's node vector.
    pub(in crate::collection::search::query) query_vector: &'a [f32],
    /// Keeps the rows at least this similar (REST `/match`'s threshold).
    pub(in crate::collection::search::query) threshold: Option<f32>,
    /// The statement's parameters.
    pub(in crate::collection::search::query) params: &'a HashMap<String, serde_json::Value>,
    /// The guard-rail context, when the entry point runs under one.
    pub(in crate::collection::search::query) ctx: Option<&'a QueryContext>,
    /// The collections `@collection`-annotated nodes read.
    pub(in crate::collection::search::query) sources: &'a MatchSources,
}

impl Collection {
    /// The rows of a MATCH whose `WHERE` ranks them by a `vector NEAR`, best
    /// first, with RETURN `ORDER BY` and `LIMIT` applied: `None` when the
    /// `WHERE` holds no `NEAR`, so the caller walks the clause as before.
    ///
    /// # Errors
    ///
    /// `VELES-010` carrying `V021` for a vector predicate a MATCH cannot run,
    /// a parameter error for a `NEAR` vector that is unbound or not a
    /// vector, a dimension mismatch, and the walk's own errors.
    pub(in crate::collection::search::query) fn match_near_ranked(
        &self,
        clause: &MatchClause,
        params: &HashMap<String, serde_json::Value>,
        ctx: Option<&QueryContext>,
        sources: &MatchSources,
    ) -> Result<Option<Vec<MatchResult>>> {
        let Some(near) = crate::velesql::match_near(clause).map_err(Error::from)? else {
            return Ok(None);
        };
        let query_vector = crate::velesql::bind_vector(near, params)?;
        self.check_match_query_vectors(clause, params, Some(&query_vector))?;
        self.match_rows_ranked(&RankedMatch {
            clause,
            query_vector: &query_vector,
            threshold: None,
            params,
            ctx,
            sources,
        })
        .map(Some)
    }

    /// Walks the pattern, scores every row, and returns them best first with
    /// RETURN `ORDER BY` (which overrides the score order) and `LIMIT`
    /// applied.
    ///
    /// # Errors
    ///
    /// A dimension mismatch, a guard-rail violation, or a storage error.
    pub(in crate::collection::search::query) fn match_rows_ranked(
        &self,
        ranked: &RankedMatch<'_>,
    ) -> Result<Vec<MatchResult>> {
        // The score sort reorders the rows, so the walk reads every one of
        // them instead of stopping at LIMIT.
        let rows = self.execute_match_reading(
            ranked.clause,
            ranked.params,
            ranked.ctx,
            ranked.sources,
            RowOrder::Rescored,
        )?;
        if rows.is_empty() {
            return Ok(rows);
        }
        let (mut scored, higher_is_better) = self.score_ranked_rows(rows, ranked)?;
        Self::sort_by_score(&mut scored, higher_is_better);
        self.apply_match_order_by(&mut scored, ranked.clause, ranked.params, ranked.sources)?;
        if let Some(limit) = super::super::match_dispatch::match_return_limit(ranked.clause) {
            scored.truncate(limit);
        }
        Ok(scored)
    }

    /// Scores each row's node against the query vector, drops the rows the
    /// threshold refuses or whose node holds no vector, and projects RETURN
    /// with the score. Returns with every storage guard released: the
    /// ordering that follows takes `config`, `vector_storage` and
    /// `payload_storage` itself, and re-acquiring a lock this thread holds
    /// deadlocks as soon as a writer queues.
    fn score_ranked_rows(
        &self,
        rows: Vec<MatchResult>,
        ranked: &RankedMatch<'_>,
    ) -> Result<(Vec<MatchResult>, bool)> {
        let (metric, dimension) = {
            let config = self.storage.config.read();
            (config.metric, config.dimension)
        };
        // vector_storage (2) before payload_storage (3), once for the loop:
        // the guards live for this one statement.
        let scored = self.score_rows_under(
            rows,
            ranked,
            &MatchReads::acquire(self, ranked.sources),
            (metric, dimension),
        )?;
        Ok((scored, metric.higher_is_better()))
    }

    /// [`Self::score_ranked_rows`] under the guards its caller holds.
    fn score_rows_under(
        &self,
        rows: Vec<MatchResult>,
        ranked: &RankedMatch<'_>,
        reads: &MatchReads<'_>,
        (metric, dimension): (DistanceMetric, usize),
    ) -> Result<Vec<MatchResult>> {
        let higher_is_better = metric.higher_is_better();
        let memo = PayloadMemo::with_annotations(&reads.payload, reads.annotations());
        let mut scored = Vec::new();
        for mut row in rows {
            let Ok(Some(node_vector)) = reads.vector.retrieve(row.node_id) else {
                continue;
            };
            validate_dimension_match(dimension, node_vector.len())?;
            let score = metric.score_as_stored(ranked.query_vector, &node_vector);
            if !crate::velesql::match_threshold_keeps(ranked.threshold, score, higher_is_better) {
                continue;
            }
            row.score = Some(score);
            row.projected = self.project_properties_with_score(
                &row.bindings,
                &row.edge_bindings,
                &row.edge_paths,
                &ranked.clause.return_clause,
                Some(score),
                &memo,
            );
            scored.push(row);
        }
        Ok(scored)
    }
}

#[cfg(test)]
#[path = "near_tests.rs"]
mod tests;
