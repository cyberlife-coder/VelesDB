//! `VectorFirst` MATCH execution: the MATCH walk, seeded by a vector search.
//!
//! When the planner picks `VectorFirst` (see
//! [`MatchQueryPlanner::seeding_similarity`] for exactly when), the walk's
//! start nodes are not every node the first pattern node matches but the
//! nodes nearest the query vector of the seeding `similarity()` leaf, nearest
//! first. Everything else is the walk every MATCH runs: the whole pattern,
//! the whole WHERE (the seeding leaf included), each path its own row. So a
//! seeded MATCH returns what an unseeded one returns.
//!
//! The seeds grow until the walk has its `LIMIT` of rows, the collection is
//! exhausted, or the farthest seed already fails the seeding leaf — every
//! node beyond it is farther still, so none of them can start a row.

use super::{MatchCall, MatchResult, MatchStorageGuards, RowOrder, StartNodes};
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::velesql::match_planner::MatchQueryPlanner;
use crate::velesql::SimilarityCondition;

impl Collection {
    /// Executes a MATCH the planner chose `VectorFirst` for, starting with
    /// `top_k` seeds, and answers what `then` makes of the rows of the last
    /// walk, under its guards ([`Self::walk_then`]).
    ///
    /// # Errors
    ///
    /// Returns an error if the clause has no seeding `similarity()` leaf, its
    /// query vector cannot be resolved, the vector search fails, the walk
    /// fails (guard rails included), or `then` fails.
    pub(in crate::collection::search::query) fn execute_match_vector_first<T>(
        &self,
        call: &MatchCall<'_>,
        top_k: usize,
        then: impl Fn(Vec<MatchResult>, &MatchStorageGuards<'_>) -> Result<T>,
    ) -> Result<T> {
        let (seed, limit) = MatchQueryPlanner::seeding_similarity(call.clause)
            .zip(call.clause.return_clause.limit)
            .ok_or_else(|| {
                Error::Query(
                    "VectorFirst requires a seeding similarity() condition and a LIMIT".to_string(),
                )
            })?;
        let query_vector = crate::velesql::bind_vector(&seed.vector, call.params)?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let total = self.vector_count();

        let mut wanted = top_k.max(limit).max(1);
        loop {
            let (seeds, last) = self.nearest_seeds(seed, &query_vector, wanted, total)?;
            let starts = StartNodes::Seeded(&seeds);
            let answer = self.walk_then(call, starts, RowOrder::Clause, |rows, guards| {
                (last || rows.len() >= limit)
                    .then(|| then(rows, guards))
                    .transpose()
            })?;
            if let Some(answer) = answer {
                return Ok(answer);
            }
            wanted = wanted.saturating_mul(2).min(total);
        }
    }

    /// The `wanted` nodes nearest `query_vector`, nearest first, and whether
    /// no node past them can start a row: the collection of `total` holds no
    /// other, or the farthest already fails `leaf`.
    fn nearest_seeds(
        &self,
        leaf: &SimilarityCondition,
        query_vector: &[f32],
        wanted: usize,
        total: usize,
    ) -> Result<(Vec<u64>, bool)> {
        let higher_is_better = self.storage.config.read().metric.higher_is_better();
        let seeds = self.search(query_vector, wanted)?;
        let exhausted = seeds.len() < wanted || wanted >= total;
        let past_threshold = seeds.last().is_some_and(|farthest| {
            !crate::velesql::similarity_holds(
                leaf.operator,
                farthest.score,
                leaf.threshold,
                higher_is_better,
            )
        });
        let ids = seeds.iter().map(|seed| seed.point.id).collect();
        Ok((ids, exhausted || past_threshold))
    }
}
