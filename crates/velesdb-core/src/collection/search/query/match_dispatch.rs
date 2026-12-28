//! Internal dispatch helpers for MATCH query execution.
//!
//! Extracted from `select_dispatch.rs` (Martin Fowler: Extract Module) to keep
//! file NLOC under 500. These methods handle MATCH dispatch, result
//! finalization, and MATCH-specific metrics.

use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::SearchResult;

use super::match_exec::{MatchCall, MatchResult, MatchStorageGuards, RowOrder, StartNodes};
use super::match_metrics::global_match_metrics;
use crate::velesql::match_planner::{MatchExecutionStrategy, MatchQueryPlanner};

impl MatchCall<'_> {
    /// Refuses the rows of a walk past the time or the number of rows the
    /// guard rails allow.
    fn check_walked(&self, rows: usize) -> Result<()> {
        let Some(ctx) = self.ctx else {
            return Ok(());
        };
        ctx.check_timeout()?;
        ctx.check_cardinality(rows)?;
        Ok(())
    }
}

impl Collection {
    /// Computes collection statistics for MATCH query planning.
    ///
    /// Gathers node count, edge count, average degree, and label statistics
    /// from the live collection data structures for cost-based strategy selection.
    // Reason: usize->f64 casts are for cost-estimation ratios, not precise calculations.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn compute_match_collection_stats(
        &self,
    ) -> crate::velesql::match_planner::MatchGraphStats {
        let total_nodes = self.row_count();
        let total_edges = self.graph.edge_store.len();
        let avg_degree = if total_nodes > 0 {
            total_edges as f64 / total_nodes as f64
        } else {
            0.0
        };
        let label_count = self.graph.edge_store.label_count();
        let label_selectivity = if label_count > 0 {
            1.0 / label_count as f64
        } else {
            1.0
        };
        crate::velesql::match_planner::MatchGraphStats {
            total_nodes,
            total_edges,
            avg_degree,
            label_count,
            label_selectivity,
        }
    }

    /// Dispatches a MATCH query through the graph traversal path.
    ///
    /// Calls the cost-based `MatchQueryPlanner` to select an execution strategy,
    /// records query metrics via [`global_match_metrics`], then delegates to
    /// the graph traversal engine.
    pub(super) fn dispatch_match_query(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
        sources: &super::match_exec::MatchSources,
    ) -> Result<Vec<SearchResult>> {
        let call = MatchCall {
            clause: match_clause,
            params,
            ctx: Some(ctx),
            sources,
        };
        let results = self.dispatch_match(&call, |mut rows, guards| {
            Self::apply_match_order_by(&mut rows, match_clause, params, guards)?;
            let limit = match_return_limit(match_clause);
            Self::hydrate_match_rows(rows, limit, guards)
        })?;
        // Reason: u128->u64 cast; query durations < u64::MAX µs (~585 millennia)
        #[allow(clippy::cast_possible_truncation)]
        let graph_latency_us = ctx.elapsed().as_micros() as u64;
        self.query
            .query_planner
            .stats()
            .update_graph_latency(graph_latency_us);
        Ok(results)
    }

    /// Public ordered-MATCH entry point: runs the full cost-based planner
    /// pipeline (guard-rail pre-check, strategy selection, metrics, RETURN
    /// `ORDER BY` with deterministic tie-break, and post-sort LIMIT) and
    /// returns ordered [`MatchResult`]s.
    ///
    /// This is the SINGLE method non-SQL surfaces (REST `/match`, the Python /
    /// TypeScript SDKs) should call so they rank identically to the SQL `/query`
    /// path instead of re-implementing ordering or returning raw traversal order
    /// (backlog #1). Unlike the backward-compatible [`execute_match`] /
    /// [`execute_match_with_similarity`] entry points (which run without a
    /// guard-rail context), this routes through the planner and enforces
    /// guard-rails.
    ///
    /// [`execute_match`]: Self::execute_match
    /// [`execute_match_with_similarity`]: Self::execute_match_with_similarity
    ///
    /// # Errors
    ///
    /// Returns an error if a guard-rail pre-check fails, or if traversal,
    /// ordering, or a guard-rail check during execution fails.
    pub fn match_query_ordered(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<MatchResult>> {
        self.match_query_ordered_reading(
            match_clause,
            params,
            &super::match_exec::MatchSources::default(),
        )
    }

    /// [`Self::match_query_ordered`] whose `@collection`-annotated nodes read
    /// `sources` too: the database's entry point for REST `/match`.
    ///
    /// # Errors
    ///
    /// As [`Self::match_query_ordered`].
    pub(crate) fn match_query_ordered_reading(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
        sources: &super::match_exec::MatchSources,
    ) -> Result<Vec<MatchResult>> {
        self.runtime
            .guard_rails
            .pre_check("default")
            .map_err(crate::error::Error::from)?;
        validate_match_clause(match_clause)?;
        let ctx = self.runtime.guard_rails.create_context();
        self.dispatch_match_ordered(match_clause, params, &ctx, sources)
    }

    /// Runs the cost-based MATCH planner and the selected execution strategy,
    /// returning the ordered, post-sort-LIMITed [`MatchResult`]s **before**
    /// conversion to [`SearchResult`].
    ///
    /// Single source of truth for non-SQL surfaces (REST `/match`, the SDKs)
    /// that need ordered graph rows: it shares the SAME planner, metrics,
    /// deterministic tie-break, and post-sort LIMIT as the SQL `/query` path
    /// ([`dispatch_match_query`](Self::dispatch_match_query)), the only
    /// difference being the return type (`MatchResult` vs the converted
    /// `SearchResult`). Without it those surfaces re-implement ordering or
    /// return raw traversal order (backlog #1).
    ///
    /// # Errors
    ///
    /// Returns an error if traversal, ordering, or a guard-rail check fails.
    ///
    pub(in crate::collection::search::query) fn dispatch_match_ordered(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
        sources: &super::match_exec::MatchSources,
    ) -> Result<Vec<MatchResult>> {
        let call = MatchCall {
            clause: match_clause,
            params,
            ctx: Some(ctx),
            sources,
        };
        self.dispatch_match(&call, |mut rows, guards| {
            Self::order_and_limit(&mut rows, &call, guards)?;
            Ok(rows)
        })
    }

    /// Runs `call` by the strategy the planner picks, and answers what
    /// `finish` makes of its rows under the guards they were read by
    /// ([`Collection::walk_then`]). Records the metrics and the breaker's
    /// outcome, once, whatever step failed.
    fn dispatch_match<R>(
        &self,
        call: &MatchCall<'_>,
        finish: impl Fn(Vec<MatchResult>, &MatchStorageGuards<'_>) -> Result<Vec<R>>,
    ) -> Result<Vec<R>> {
        // Before the planner: VectorFirst and GraphFirst must refuse the same
        // query vectors (`QueryVectorTarget`).
        self.check_match_query_vectors(call.clause, call.params, None)?;
        let start = std::time::Instant::now();
        if call
            .clause
            .where_clause
            .as_ref()
            .and_then(crate::velesql::match_planner::first_similarity)
            .is_some()
        {
            global_match_metrics().record_similarity_query();
        }

        let result = self.run_match_strategy(call, |rows, guards| {
            call.check_walked(rows.len())?;
            finish(rows, guards)
        });
        let breaker = &self.runtime.guard_rails.circuit_breaker;
        match &result {
            Ok(rows) => {
                breaker.record_success();
                let max_depth = MatchQueryPlanner::count_hops(call.clause);
                global_match_metrics().record_success(start.elapsed(), rows.len(), max_depth);
            }
            Err(error) => {
                breaker.record_error(error);
                global_match_metrics().record_failure(start.elapsed());
            }
        }
        count_guard_rail_stop(result)
    }

    /// Dispatches to the strategy the planner picks for `call`.
    fn run_match_strategy<T>(
        &self,
        call: &MatchCall<'_>,
        finish: impl Fn(Vec<MatchResult>, &MatchStorageGuards<'_>) -> Result<T>,
    ) -> Result<T> {
        // A `vector NEAR` in WHERE ranks the rows whatever the planner would
        // choose: they come best first, and `finish` keeps that order unless
        // RETURN has an ORDER BY.
        if let Some(ranked) = self.match_near_ranked(call, &finish)? {
            return Ok(ranked);
        }
        let stats = self.compute_match_collection_stats();
        let strategy = MatchQueryPlanner::plan(call.clause, &stats);
        tracing::debug!(strategy = ?strategy, "MATCH execution strategy selected");
        match strategy {
            MatchExecutionStrategy::VectorFirst { top_k, .. } => {
                self.execute_match_vector_first(call, top_k, finish)
            }
            MatchExecutionStrategy::GraphFirst { .. } => {
                self.walk_then(call, StartNodes::Scan, RowOrder::Clause, finish)
            }
        }
    }

    /// Applies RETURN `ORDER BY` and `LIMIT` to the rows of `call`.
    ///
    /// # Errors
    ///
    /// As [`Self::order_match_results`].
    pub(in crate::collection::search::query) fn order_and_limit(
        rows: &mut Vec<MatchResult>,
        call: &MatchCall<'_>,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<()> {
        Self::apply_match_order_by(rows, call.clause, call.params, guards)?;
        if let Some(limit) = match_return_limit(call.clause) {
            rows.truncate(limit);
        }
        Ok(())
    }

    /// Applies RETURN `ORDER BY` (with the deterministic `(node_id, depth, path)`
    /// tie-break baseline) to raw MATCH results in place. Sorts only when an
    /// ORDER BY is present, so traversal-order output is otherwise preserved.
    ///
    /// Single source of truth shared by the SQL `/query` finalize path and the
    /// direct `execute_match` / `execute_match_with_similarity` entry points
    /// (REST `/match`, the SDKs) so every surface orders identically.
    pub(in crate::collection::search::query) fn apply_match_order_by(
        results: &mut Vec<MatchResult>,
        match_clause: &crate::velesql::MatchClause,
        params: &std::collections::HashMap<String, serde_json::Value>,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<()> {
        if let Some(order_by) = match_clause.return_clause.order_by.as_ref() {
            sort_match_baseline(results);
            for item in order_by.iter().rev() {
                Self::order_match_results(results, &item.expr, item.descending, params, guards)?;
            }
        }
        Ok(())
    }
}

/// Refuses a MATCH clause `QueryValidator` refuses, before any traversal,
/// with the code `Database::execute_query` gives the same clause inside a
/// statement (`VELES-010` carrying the validation code). The entry points
/// that take a bare `MatchClause` call it, so a MATCH is validated by one rule
/// set whichever surface it arrives through.
pub(in crate::collection::search::query) fn validate_match_clause(
    match_clause: &crate::velesql::MatchClause,
) -> Result<()> {
    crate::velesql::ensure_match_runnable(match_clause)
}

/// Counts a MATCH stopped by a guard rail during execution — depth,
/// cardinality, memory or timeout, raised by the strategy or by the final
/// checks — in `velesdb_match_guardrail_hits_total`, and passes the result on.
///
/// Every MATCH under a guard-rail context runs through
/// [`Collection::dispatch_match`], which ends here, so each stop is counted
/// once. A rate-limit or circuit-breaker refusal happens before a MATCH
/// starts and is not one of these (see `velesdb_rate_limit_requests_total`).
fn count_guard_rail_stop<T>(result: Result<T>) -> Result<T> {
    if matches!(result, Err(crate::error::Error::GuardRail { .. })) {
        global_match_metrics().record_guard_rail_hit();
    }
    result
}

/// The RETURN `LIMIT` of a MATCH, as written: validation has refused one above
/// `MAX_SELECT_LIMIT` (`V024`). `None` means none was, so the caller leaves
/// the result set to the walk's cardinality bound (`RowBound`).
pub(in crate::collection::search::query) fn match_return_limit(
    match_clause: &crate::velesql::MatchClause,
) -> Option<usize> {
    match_clause
        .return_clause
        .limit
        .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
}

/// Deterministic ORDER BY tie-break baseline keyed by `(node_id, depth, path)` —
/// a total order over connected matches: a single-node match has a unique
/// `node_id` (empty path); a multi-node match is fixed by its edge-id `path`
/// (edge ids are unique, so the path determines the whole route). `node_id`
/// alone is NOT unique for multi-node patterns (the matched node repeats across
/// results that differ only in their bindings). Applied before the stable
/// per-column sorts so rows equal on every ORDER BY key order deterministically.
fn sort_match_baseline(results: &mut [super::match_exec::MatchResult]) {
    results.sort_unstable_by(|a, b| {
        a.node_id
            .cmp(&b.node_id)
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.path.cmp(&b.path))
    });
}
