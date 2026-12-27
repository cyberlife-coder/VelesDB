//! Database-level aggregation entry point.
//!
//! Extracted from `query_engine.rs` (file NLOC budget) so every surface — the
//! server `/query` handler, the CLI REPL, and future SDK consumers — can route
//! `GROUP BY` / scalar-aggregate queries through one method instead of each
//! re-implementing collection resolution or the read gate.

use std::collections::HashMap;

use super::query_engine_join::unwindow;
use super::read_authorization::{AuthorizedQuery, GateDecisions};
use super::Database;
use crate::Result;

/// What `EXPLAIN ANALYZE` measures of the read it runs: its result rows, the
/// graph nodes and edges visited, and the filter strategy that ran.
type AnalyzedRead = (u64, u64, u64, Option<crate::velesql::FilterStrategy>);

impl Database {
    /// Executes a `GROUP BY` / scalar-aggregate SELECT, returning the aggregate
    /// result as JSON (a single object for scalar aggregates, an array of group
    /// objects for `GROUP BY`). `LIMIT` and `OFFSET` bound either one's rows:
    /// an empty array when they leave none (`SELECT COUNT(*) … LIMIT 0`).
    ///
    /// The target collection is the query's `FROM` clause, which the grammar
    /// requires of every `SELECT`; `params` never names it (`_collection`
    /// addresses a top-level `MATCH` alone, [`crate::velesql::collection_target`]).
    /// Callers should gate on
    /// [`crate::velesql::SelectStatement::is_aggregation_query`] — non-aggregate
    /// SELECTs belong on [`Database::execute_query`].
    ///
    /// Like [`Database::execute_query`], it passes the control-plane read gate
    /// before reading anything: a [`Deny`](crate::AccessDecision::Deny) aborts
    /// it with the observer's error, and an
    /// [`AllowWithScope`](crate::AccessDecision::AllowWithScope) filter is
    /// applied to the rows read of the collection, so `COUNT`, `SUM`, `AVG`,
    /// `MIN`, `MAX`, `GROUP BY` and `HAVING` see only the scoped rows.
    ///
    /// # Errors
    ///
    /// Returns an error if validation fails, the read gate refuses the read,
    /// the collection cannot be resolved, or aggregation execution fails;
    /// [`crate::error::GuardRailKind::Capacity`] when its `LIMIT`, or the
    /// groups it returns, exceed `search.max_results`.
    pub fn execute_aggregate(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value> {
        // Reported like any `execute_query` statement: once, at its boundary,
        // its scalar subqueries included; bounded by `search.max_results`
        // there too, by its groups (#2591).
        self.report_statement(query, params, || {
            crate::guardrails::within_ceiling(
                query,
                self.config.search.max_results,
                || self.execute_aggregate_gated(query, params, &GateDecisions::default()),
                crate::guardrails::aggregate_rows,
            )
        })
    }

    /// [`execute_aggregate`](Self::execute_aggregate) sharing the caller's
    /// statement gate memo (issue #2588): a scalar subquery resolving to this
    /// aggregate replays the outer statement's decisions rather than
    /// consulting the observer a second time for the same collection.
    /// Unreported, like `execute_query_gated`: the statement's entry point
    /// reports it.
    pub(super) fn execute_aggregate_gated(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<serde_json::Value> {
        // What the statement alone decides, before anything is read; then its
        // scalar subqueries (EPIC-039) in WHERE/HAVING, so the aggregate
        // engine sees a subquery-free AST. Each subquery runs through
        // `execute_query` / `execute_aggregate`, so it is decided by the read
        // gate on its own collection.
        let query = &*crate::velesql::runnable(query)?;
        crate::velesql::ensure_aggregated(query)?;
        let resolved = self.resolve_subqueries(query, params, decisions)?;
        let query = resolved.as_ref().unwrap_or(query);
        let authorized = self.admit_statement(query, params, decisions)?;
        let collection = self.resolve_read_target(&authorized, AGGREGATE_TARGET_MISSING)?;
        if !authorized.query().select.joins.is_empty() {
            return self.aggregate_joined(&authorized, &collection, params);
        }
        collection.aggregate_resolved(authorized.query(), params)
    }

    /// The executed read of `EXPLAIN ANALYZE`, counted: the rows the
    /// statement returns, the graph nodes and edges it visited and the
    /// filter strategy that ran. An aggregation runs the aggregate engine
    /// ([`Self::execute_statement`] routes it the same way), so its rows are
    /// its result rows — one object for a scalar aggregate, one per group —
    /// never the points it scanned.
    pub(super) fn execute_analyzed(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<AnalyzedRead> {
        if !query.is_aggregation() {
            let (results, nodes, edges, strategy) =
                self.execute_query_counted(query, params, decisions)?;
            return Ok((results.len() as u64, nodes, edges, strategy));
        }
        let answer = self.execute_aggregate_gated(query, params, decisions)?;
        let rows = crate::guardrails::aggregate_rows(&answer);
        Ok((rows as u64, 0, 0, None))
    }

    /// An aggregation over a JOIN: the joined rows, WHERE applied and
    /// unwindowed, grouped as a scan's points are
    /// ([`crate::collection::Collection::aggregate_rows`]). Before, the JOIN
    /// was dropped and the base collection aggregated alone.
    fn aggregate_joined(
        &self,
        authorized: &AuthorizedQuery<'_>,
        collection: &crate::collection::Collection,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let query = authorized.query();
        let scope = authorized.scope_of(&query.select)?;
        let ctx = collection
            .prepare_query_context(query, "default")?
            .for_join_input();
        let mut rows_query = query.clone();
        let select = &mut rows_query.select;
        select.columns = crate::velesql::SelectColumns::All;
        select.group_by = None;
        select.having = None;
        // DISTINCT, ORDER BY, OFFSET and LIMIT are the groups'.
        unwindow(select);
        let budget = select.clone();
        let rows = self
            .joined_rows(rows_query, &budget, scope, collection, params, &ctx)?
            .rows;
        let result = crate::collection::Collection::aggregate_rows(query, &rows, params, &|| {
            collection.check_read_deadline(&ctx)
        })?;
        collection.finish_returned_rows(&ctx, result.as_array().map_or(1, Vec::len))?;
        Ok(result)
    }
}

/// The refusal of an aggregation query that names no collection.
const AGGREGATE_TARGET_MISSING: &str =
    "aggregation query requires a target collection. Use SELECT ... FROM <collection> ... GROUP BY.";
