//! Grouped aggregation query execution (GROUP BY).
//!
//! Extracted from aggregation.rs for complexity reduction (Plan 04-04).
//! Rows are grouped by the engine-shared [`crate::velesql::Grouper`], ordered
//! and paged by [`crate::velesql::SelectStatement::window_groups`]; HAVING's
//! parameters are bound in `having.rs`.

use super::super::match_exec::MatchStorageGuards;
use super::super::row_universe::RowScope;
use super::super::where_eval::GraphMatchEvalCache;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::SearchResult;
use crate::velesql::{GroupInput, Grouper, HavingClause, Query};
use std::collections::HashMap;

#[cfg(test)]
#[path = "grouped_tests.rs"]
mod tests;

fn feed_joined_groups(
    ordered: &[&SearchResult],
    grouper: &mut Grouper<'_>,
    check_deadline: &dyn Fn() -> Result<()>,
) -> Result<()> {
    const ROWS_PER_CHECK: usize = 100;
    for batch in ordered.chunks(ROWS_PER_CHECK) {
        check_deadline()?;
        for row in batch {
            grouper.push(GroupInput::new(
                row.point.id,
                0.0,
                row.point.payload.as_ref(),
            ))?;
        }
    }
    Ok(())
}

impl Collection {
    /// Execute a grouped aggregation query (GROUP BY) with optional HAVING
    /// filter, `having` with its parameters bound.
    pub(crate) fn execute_grouped_aggregate(
        &self,
        query: &Query,
        having: Option<&HavingClause>,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let stmt = &query.select;
        // Rows carry no search score here, so the metric direction is moot.
        let mut grouper = Grouper::new(stmt, having, true)?;
        self.scan_and_group(stmt, &mut grouper, params)?;

        let rows = grouper
            .finish_with_windows(stmt.columns.window_functions())
            .into_iter()
            .map(|group| group.row)
            .collect();
        Self::windowed_aggregate(stmt, rows)
    }

    /// Aggregates rows the caller produced — a JOIN's joined rows, WHERE
    /// already applied — through the same [`Grouper`] and the same window
    /// ([`Self::windowed_aggregate`]) as a scan's.
    ///
    /// # Errors
    ///
    /// Returns an error for an unbound HAVING parameter, an invalid grouped
    /// sort key, a group count above the budget or an expired deadline.
    pub(crate) fn aggregate_rows(
        query: &Query,
        rows: &[SearchResult],
        params: &HashMap<String, serde_json::Value>,
        check_deadline: &dyn Fn() -> Result<()>,
    ) -> Result<serde_json::Value> {
        let stmt = &query.select;
        let having = stmt
            .having
            .as_ref()
            .map(|h| Self::resolve_having_params(h, params))
            .transpose()?;
        let mut grouper = Grouper::new(stmt, having.as_ref(), true)?;
        check_deadline()?;
        // Id order, as a scan feeds the grouper (stable for 1:N joins).
        let mut ordered: Vec<_> = rows.iter().collect();
        ordered.sort_by_key(|row| row.point.id);
        feed_joined_groups(&ordered, &mut grouper, check_deadline)?;
        check_deadline()?;
        let groups: Vec<serde_json::Value> = grouper
            .finish_with_windows(stmt.columns.window_functions())
            .into_iter()
            .map(|group| group.row)
            .collect();
        check_deadline()?;
        Self::windowed_aggregate(stmt, groups)
    }

    /// An aggregate's answer from its group rows, whatever produced them, cut
    /// to the statement's window
    /// ([`window_groups`](crate::velesql::SelectStatement::window_groups)):
    /// the array of its groups for a GROUP BY; without one, the one group's
    /// object, or an empty array when the window leaves it out.
    pub(super) fn windowed_aggregate(
        stmt: &crate::velesql::SelectStatement,
        groups: Vec<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let mut rows = stmt.window_groups(groups)?;
        let scalar = if stmt.group_by.is_none() {
            rows.pop()
        } else {
            None
        };
        Ok(scalar.unwrap_or(serde_json::Value::Array(rows)))
    }

    /// Scans all points, applies WHERE filter, and feeds each kept row to
    /// `grouper`.
    // Both storage guards are lent by reference into MatchStorageGuards and
    // read throughout the scan. Acquisition order is the decree recorded
    // below (2 then 3); see tests/tokio_blocking_lock_contention_repro.rs.
    #[expect(clippy::significant_drop_tightening)]
    fn scan_and_group(
        &self,
        stmt: &crate::velesql::SelectStatement,
        grouper: &mut Grouper<'_>,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        let where_clause = stmt.where_clause.as_ref();
        let use_runtime = Self::needs_runtime_where_eval(where_clause);
        let needs_vector_eval = where_clause.is_some_and(Self::condition_requires_vector_eval);
        let filter = Self::build_static_filter(where_clause, use_runtime, params)?;

        // LOCK ORDER: metric snapshot (config, rank 1) first, then
        // vector_storage(2) before payload_storage(3) — the pair was
        // reversed here. See tests/tokio_blocking_lock_contention_repro.rs.
        let (metric, rows) = self.aggregate_config_snapshot();
        let vector_storage = self.storage.vector_storage.read();
        let payload_storage = self.storage.payload_storage.read();
        let match_guards =
            MatchStorageGuards::single(metric, rows, &vector_storage, &payload_storage);
        // Rows feed the grouper in id order, so a float SUM or AVG adds its
        // values in the same order on every run, whatever the storage order.
        let ids = Self::aggregate_scan_ids(
            RowScope::of_where(where_clause).universe(rows),
            &vector_storage,
            &payload_storage,
            filter.as_ref(),
        );
        let mut graph_cache = GraphMatchEvalCache::default();
        let now_secs = crate::expiry::now_unix_secs();

        for row in super::live_rows(&ids, &*payload_storage, now_secs) {
            let (id, payload) = row?;
            let passes = if use_runtime {
                let mut rt_ctx = super::RuntimeWhereCtx {
                    vector_storage: &*vector_storage,
                    stmt,
                    params,
                    needs_vector_eval,
                    graph_cache: &mut graph_cache,
                    match_guards: &match_guards,
                };
                self.runtime_where_passes(id, payload.as_ref(), &mut rt_ctx)?
            } else {
                let filter = filter.as_ref();
                filter.is_none_or(|filter| filter.matches_point(id, payload.as_ref()))
            };
            if !passes {
                continue;
            }
            grouper.push(GroupInput::new(id, 0.0, payload.as_ref()))?;
        }

        match_guards.settle()
    }

    /// Checks whether runtime WHERE evaluation is needed for the given clause.
    fn needs_runtime_where_eval(where_clause: Option<&crate::velesql::Condition>) -> bool {
        where_clause.is_some_and(|cond| {
            Self::condition_contains_graph_match(cond) || Self::condition_requires_vector_eval(cond)
        })
    }

    /// Builds a static `Filter` from the WHERE clause when runtime eval is not needed.
    ///
    /// # Errors
    ///
    /// Returns an error when a WHERE parameter placeholder is missing from
    /// `params` (never silently converts it to `NULL`).
    pub(super) fn build_static_filter(
        where_clause: Option<&crate::velesql::Condition>,
        use_runtime: bool,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Option<crate::filter::Filter>> {
        if use_runtime {
            return Ok(None);
        }
        where_clause
            .map(|cond| {
                let resolved = crate::velesql::bind_condition(cond, params)?;
                Ok(crate::filter::Filter::new(crate::filter::Condition::from(
                    resolved,
                )))
            })
            .transpose()
    }
}
