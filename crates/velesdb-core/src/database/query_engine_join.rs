//! The JOIN path of a SELECT: the base rows, filtered by the predicates on
//! the base collection alone, joined side by side, then filtered by every
//! predicate that reads a join side and windowed (DISTINCT, ORDER BY, OFFSET,
//! LIMIT) as joined rows.
//!
//! Extracted from `query_engine.rs` (file line budget).

use crate::collection::search::query::{ScoredSelect, WindowRankInputs};
use crate::velesql::join_where::{self, JoinWhere};
use crate::velesql::{pushdown, JoinClause};
use crate::{Result, SearchResult};

use super::read_authorization::{narrow_where, AuthorizedQuery};
use super::Database;

#[cfg(test)]
#[path = "join_clock_tests.rs"]
mod clock_tests;

/// The leading collection owns the final output quota of a statement containing a JOIN.
pub(super) struct JoinedRead<'a> {
    statement: &'a AuthorizedQuery<'a>,
    ctx: crate::guardrails::QueryContext,
}

impl<'a> JoinedRead<'a> {
    pub(super) fn begin(
        statement: &'a AuthorizedQuery<'a>,
        leading: &crate::collection::Collection,
    ) -> Option<Self> {
        let query = statement.query();
        let other_selects = query
            .compound
            .iter()
            .flat_map(|set| &set.operations)
            .map(|(_, select)| select);
        if std::iter::once(&query.select)
            .chain(other_selects)
            .all(|select| select.joins.is_empty())
        {
            return None;
        }
        Some(Self {
            statement,
            ctx: leading.guard_rails().create_context(),
        })
    }

    /// Every operand supplies candidates until the outer JOIN or set operation has its page.
    fn operand(
        &self,
        db: &Database,
        query: &crate::velesql::Query,
        collection: &crate::collection::Collection,
        params: &std::collections::HashMap<String, serde_json::Value>,
        probe: Option<&crate::database::StrategyProbeSlot>,
    ) -> Result<Vec<SearchResult>> {
        let mut ctx = collection
            .prepare_query_context(query, "default")?
            .for_join_input();
        let statement = self.statement.query();
        ctx.window_rank_inputs =
            crate::velesql::compound_rank_inputs(statement, &query.select.columns);
        let rows = if query.select.joins.is_empty() {
            collection.execute_in_query_context(query, params, &ctx)?.0
        } else {
            let scope = self.statement.scope_of(&query.select)?;
            db.execute_joined_select(query, scope, collection, params, &ctx)?
        };
        if query.select.from != statement.select.from {
            collection.guard_rails().circuit_breaker.record_success();
        }
        if let (Some(slot), Some(strategy)) = (probe, ctx.executed_filter_strategy()) {
            slot.record(strategy);
        }
        Ok(rows)
    }

    pub(super) fn finish(
        &self,
        collection: &crate::collection::Collection,
        returned: usize,
    ) -> Result<()> {
        collection.finish_returned_rows(&self.ctx, returned)
    }
}

/// A WHERE the joined rows answer judges the candidates of the base read's
/// `NEAR` once it has searched: post-filtering, what `EXPLAIN ANALYZE`
/// reports as ran (`executed_filter_strategy`), unless the base read ran a
/// filtered search of its own and recorded it.
fn record_post_join_filtering(
    base: &crate::velesql::Query,
    post_join_filters: &[crate::velesql::Condition],
    ctx: &crate::guardrails::QueryContext,
) {
    let near = base
        .select
        .where_clause
        .as_ref()
        .is_some_and(crate::velesql::Condition::has_vector_search);
    if near && !post_join_filters.is_empty() && ctx.executed_filter_strategy().is_none() {
        ctx.executed_strategy_slot()
            .record(crate::velesql::FilterStrategy::PostFilter);
    }
}

impl Database {
    /// Runs one operand against its base collection under the statement's output window.
    pub(super) fn execute_select_operand(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        probe: Option<&crate::database::StrategyProbeSlot>,
        leading: (&crate::velesql::Query, &crate::collection::Collection),
        joined: Option<&JoinedRead<'_>>,
    ) -> Result<Vec<SearchResult>> {
        let other;
        let collection = if query.select.from == leading.0.select.from {
            leading.1
        } else {
            other = self.resolve_collection(&query.select.from)?;
            &other
        };
        if let Some(joined) = joined {
            return joined.operand(self, query, collection, params, probe);
        }
        match probe {
            Some(slot) => collection.execute_query_probed(query, params, slot),
            None if leading.0.compound.is_some() => collection.execute_set_operand(
                query,
                params,
                crate::velesql::compound_rank_inputs(leading.0, &query.select.columns),
            ),
            None => collection
                .execute_query_traced(query, params, "default")
                .map(|(rows, _)| rows),
        }
    }

    /// Execute the base scan of `query`, a SELECT with JOINs, join its matches,
    /// then group and window those joined rows using the original SELECT.
    /// `scope` narrows the base scan ([`Self::joined_rows`]).
    fn execute_joined_select(
        &self,
        query: &crate::velesql::Query,
        scope: Option<crate::velesql::Condition>,
        base_collection: &crate::collection::Collection,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
    ) -> Result<Vec<SearchResult>> {
        let select = &query.select;
        let mut rows_query = query.clone();
        let deferred_let = defer_join_outputs(&mut rows_query);
        let window = JoinWindow::take(&mut rows_query.select);
        let selected = self.joined_rows(rows_query, select, scope, base_collection, params, ctx)?;
        let rows = window.apply(
            selected.rows,
            select,
            base_collection,
            params,
            deferred_let.as_deref(),
            WindowRankInputs::new(selected.source, &ctx.window_rank_inputs),
        )?;
        base_collection.check_read_deadline(ctx)?;
        Ok(rows)
    }

    /// The joined rows of `query` (a SELECT with JOINs, its window removed),
    /// WHERE applied, in base order. `select` supplies the original JOIN
    /// scope and the window that bounds how many joined rows are needed.
    /// `scope`, the read gate's ([`AuthorizedQuery::scope_of`]), narrows the
    /// base read whatever the types of the joins: a base row out of it is not
    /// there for them, and no name of the statement reaches it.
    pub(super) fn joined_rows(
        &self,
        mut query: crate::velesql::Query,
        select: &crate::velesql::SelectStatement,
        scope: Option<crate::velesql::Condition>,
        base_collection: &crate::collection::Collection,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
    ) -> Result<ScoredSelect> {
        let split = Self::prepare_join_pushdown(&mut query, params)?;
        if let Some(scope) = scope {
            narrow_where(&mut query.select.where_clause, scope);
        }
        let post_join_filters =
            self.bind_post_join_text_matches(base_collection, select, split.joined)?;
        let joins = executed_joins(select, split.needs_base_row);
        let row_budget = Self::join_row_budget(select, &post_join_filters);
        // A RIGHT or FULL join tells an unmatched joined point only against
        // every base row, so it reads them all at once.
        let reads_all = joins.iter().any(JoinClause::keeps_unmatched_side_rows);
        let mut fetch = BaseFetch::new(if reads_all {
            BaseFetch::CEILING
        } else {
            row_budget
        });
        let plan = JoinPlan {
            select,
            joins: &joins,
            pushed: &split.pushed,
            post_join_filters: &post_join_filters,
            row_budget,
            collection: base_collection,
            params,
        };
        loop {
            let base = Self::base_rows(base_collection, &mut query, fetch.rows, params, ctx)?;
            let base_len = base.rows.len();
            let joined = self.join_base_rows(base.rows, &plan)?;
            if fetch.is_enough(base_len, joined.len()) {
                record_post_join_filtering(&query, &post_join_filters, ctx);
                return Ok(ScoredSelect {
                    rows: joined,
                    source: base.source,
                });
            }
            fetch.grow();
        }
    }

    /// The first `fetch` base rows of `query` (its joins and join-side
    /// predicates removed), under the statement's JOIN context.
    fn base_rows(
        collection: &crate::collection::Collection,
        query: &mut crate::velesql::Query,
        fetch: usize,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
    ) -> Result<ScoredSelect> {
        query.select.limit = Some(u64::try_from(fetch).unwrap_or(u64::MAX));
        // `ensure_runnable` asked this of the same split (`JoinWhere::split`)
        // of the same WHERE: binding its parameters changes no shape.
        debug_assert!(query.select.where_clause.as_ref().is_none_or(|searched| {
            crate::velesql::validate_vector_predicates(searched).is_ok()
        }));
        collection.execute_select_in_context(query, params, ctx)
    }

    /// Joins the base rows of a SELECT: each scoped under the FROM alias
    /// (`velesql::scope_base`), every JOIN in turn, then the cross-source
    /// filters.
    fn join_base_rows(
        &self,
        base: Vec<SearchResult>,
        plan: &JoinPlan<'_>,
    ) -> Result<Vec<SearchResult>> {
        let select = plan.select;
        let from_alias = crate::velesql::base_side(select);
        let mut results = scope_base_rows(base, from_alias);
        let mut prior_aliases = vec![from_alias];
        let mut after_outer_join = false;
        warn_at_ceiling(results.len());
        for (at, join) in plan.joins.iter().enumerate() {
            // Each join side is filtered by the pushed predicates on ITS
            // columns only: another side's predicate would empty its store.
            let sides = pushdown::extract_join_tables(std::slice::from_ref(join));
            let pushed: Vec<crate::velesql::Condition> = plan
                .pushed
                .iter()
                .filter(|c| pushdown::reads_only(c, &sides))
                .cloned()
                .collect();
            let step = JoinStep {
                pushed: &pushed,
                row_budget: plan.row_budget_of(at),
                prior_aliases: &prior_aliases,
                after_outer_join,
            };
            results = self.execute_single_join(results, join, &step)?;
            warn_at_ceiling(results.len());
            prior_aliases.push(crate::velesql::side_alias(
                join.alias.as_deref(),
                &join.table,
            ));
            after_outer_join |= join.keeps_unmatched_side_rows();
        }
        if !plan.post_join_filters.is_empty() {
            results = Self::apply_post_join_filters(
                plan.collection,
                results,
                plan.post_join_filters,
                plan.params,
                &select.from_alias,
            )?;
        }
        Ok(results)
    }

    /// Splits the WHERE of `query` between its base read and the joined rows
    /// ([`JoinWhere::split`], the split its refusals were decided on), and
    /// clears its JOINs: `query` is left as the base read.
    ///
    /// All sides and retries read the same bound parameters and `NOW()` instant.
    fn prepare_join_pushdown(
        query: &mut crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<JoinWhere> {
        let select = &mut query.select;
        let bound = join_where::resolve_join_text_matches(select)?
            .map(|condition| crate::velesql::bind_query_condition(&condition, params))
            .transpose()?;
        let mut split = JoinWhere::split(select, bound.as_ref())?;
        tracing::debug!(
            pushed = split.pushed.len(),
            joined = split.joined.len(),
            needs_base_row = split.needs_base_row,
            "JOIN pushdown analysis"
        );
        select.joins.clear();
        select.where_clause = split.base.take();
        Ok(split)
    }

    /// Computes the bound on joined rows to materialize.
    ///
    /// When the query has an explicit LIMIT, no post-join filters, and no
    /// ORDER BY (which could reorder past the window), the bound is the
    /// effective `LIMIT + OFFSET`. GROUP BY / HAVING / DISTINCT and window functions also disqualify
    /// the bounded shape: SQL LIMIT bounds output *groups/rows*, not input rows,
    /// so truncating joined input to `LIMIT` would drop rows that belong to
    /// groups still inside the window. Otherwise downstream stages may reorder or
    /// drop rows, so we fall back to the conservative server-side ceiling
    /// [`JOIN_ROW_CEILING`] — still bounding OOM without affecting correctness.
    ///
    /// [`JOIN_ROW_CEILING`]: crate::collection::search::query::JOIN_ROW_CEILING
    pub(super) fn join_row_budget(
        select: &crate::velesql::SelectStatement,
        post_join_filters: &[crate::velesql::Condition],
    ) -> usize {
        use crate::collection::search::query::JOIN_ROW_CEILING;
        let bounded_shape = post_join_filters.is_empty()
            && select.order_by.is_none()
            && select.group_by.is_none()
            && select.having.is_none()
            && !select.reshapes_rows_before_window();
        match select.limit {
            Some(limit) if bounded_shape => {
                let limit = usize::try_from(limit).unwrap_or(JOIN_ROW_CEILING);
                let offset = select
                    .offset
                    .map_or(0, |o| usize::try_from(o).unwrap_or(JOIN_ROW_CEILING));
                limit.saturating_add(offset).min(JOIN_ROW_CEILING)
            }
            _ => JOIN_ROW_CEILING,
        }
    }
}

/// The joins a SELECT runs: as written, or without the rows that carry no
/// base row when its WHERE needs one ([`JoinWhere`]).
fn executed_joins(
    select: &crate::velesql::SelectStatement,
    needs_base_row: bool,
) -> std::borrow::Cow<'_, [JoinClause]> {
    if needs_base_row && select.keeps_unmatched_side_rows() {
        select.joins.iter().map(JoinClause::of_base_rows).collect()
    } else {
        select.joins.as_slice().into()
    }
}

/// What joining a SELECT's base rows reads ([`Database::joined_rows`]).
struct JoinPlan<'a> {
    /// The SELECT with its original FROM, JOINs and result window.
    select: &'a crate::velesql::SelectStatement,
    /// The joins to run ([`executed_joins`]).
    joins: &'a [JoinClause],
    /// The predicates pushed below the INNER join whose side they read.
    pushed: &'a [crate::velesql::Condition],
    /// The predicates that hold on the joined rows.
    post_join_filters: &'a [crate::velesql::Condition],
    /// Joined rows needed at most, of the last join.
    row_budget: usize,
    /// The base collection, which evaluates the cross-source filters.
    collection: &'a crate::collection::Collection,
    params: &'a std::collections::HashMap<String, serde_json::Value>,
}

impl JoinPlan<'_> {
    /// How many rows the join at position `at` may emit: what the window
    /// needs from the last one, whose rows are the answer; the ceiling from
    /// an earlier one, whose rows a later join may drop.
    fn row_budget_of(&self, at: usize) -> usize {
        if at + 1 == self.joins.len() {
            self.row_budget
        } else {
            crate::collection::search::query::JOIN_ROW_CEILING
        }
    }
}

/// Logs a stage of a JOIN — its base read or one of its joins — that reached
/// the row ceiling: the rows past it are not joined.
fn warn_at_ceiling(rows: usize) {
    let ceiling = crate::collection::search::query::JOIN_ROW_CEILING;
    if rows >= ceiling {
        tracing::warn!(
            ceiling,
            "a JOIN stage reached the row ceiling; rows past it may be missing"
        );
    }
}

/// What one JOIN of a chain reads besides the rows and the clause
/// ([`Database::execute_single_join`]).
pub(super) struct JoinStep<'a> {
    /// The pushed predicates on this join's side.
    pub(super) pushed: &'a [crate::velesql::Condition],
    /// Joined rows needed at most.
    pub(super) row_budget: usize,
    /// The sides the rows already carry, the FROM side first.
    pub(super) prior_aliases: &'a [&'a str],
    /// Whether an earlier join of the chain was RIGHT or FULL, and so gave a
    /// row for each point of its side.
    pub(super) after_outer_join: bool,
}

/// The base rows of a JOIN, each one's payload scoped under the FROM side's
/// name `alias` (`velesql::scope_base`).
fn scope_base_rows(base: Vec<SearchResult>, alias: &str) -> Vec<SearchResult> {
    base.into_iter()
        .map(|mut row| {
            let id = row.point.id;
            row.point.payload = Some(crate::velesql::scope_base(
                row.point.payload.take(),
                alias,
                id,
            ));
            row
        })
        .collect()
}

/// Keep the base scan on source points. Vector groups aggregate the joined
/// rows that survive WHERE, including every match for the same base point.
/// Window functions and LET bindings also need their joined or grouped inputs.
fn defer_join_outputs(
    query: &mut crate::velesql::Query,
) -> Option<Vec<crate::velesql::LetBinding>> {
    let select = &mut query.select;
    if select.is_vector_group_by() {
        select.columns = crate::velesql::SelectColumns::All;
        select.group_by = None;
        select.having = None;
    } else if !select.columns.clear_window_functions() {
        return None;
    }
    Some(std::mem::take(&mut query.let_bindings))
}

/// The clauses a JOIN applies to its joined rows rather than to the base
/// collection: DISTINCT, ORDER BY, OFFSET, LIMIT (the SELECT default when
/// absent).
pub(super) struct JoinWindow {
    distinct: crate::velesql::DistinctMode,
    order_by: Option<Vec<crate::velesql::SelectOrderBy>>,
    offset: Option<u64>,
    limit: Option<u64>,
}

impl JoinWindow {
    /// Moves the window out of `select`, leaving the base query unwindowed.
    pub(super) fn take(select: &mut crate::velesql::SelectStatement) -> Self {
        Self {
            distinct: std::mem::take(&mut select.distinct),
            order_by: select.order_by.take(),
            offset: select.offset.take(),
            limit: select.limit.take(),
        }
    }

    /// The joined rows, deduplicated, ordered and windowed.
    fn apply(
        self,
        mut rows: Vec<SearchResult>,
        select: &crate::velesql::SelectStatement,
        collection: &crate::collection::Collection,
        params: &std::collections::HashMap<String, serde_json::Value>,
        deferred_let: Option<&[crate::velesql::LetBinding]>,
        rank_inputs: WindowRankInputs<'_>,
    ) -> Result<Vec<SearchResult>> {
        let limit = usize::try_from(self.limit.unwrap_or(crate::velesql::DEFAULT_SELECT_LIMIT))
            .unwrap_or(usize::MAX);
        if let Some(bindings) = deferred_let {
            return collection.apply_select_postprocessing(
                select,
                rows,
                params,
                limit,
                bindings,
                rank_inputs,
            );
        }
        if self.distinct == crate::velesql::DistinctMode::All {
            rows = crate::velesql::distinct_evaluator::apply_distinct(rows, &select.columns);
        }
        if let Some(order_by) = &self.order_by {
            collection.apply_order_by(&mut rows, order_by, params)?;
        }
        let offset = usize::try_from(self.offset.unwrap_or(0)).unwrap_or(usize::MAX);
        Ok(rows.into_iter().skip(offset).take(limit).collect())
    }
}

/// How many base rows the JOIN path fetches. A bounded window keeps the base
/// order, so the first `row_budget` joined rows are the answer: fetch that
/// many base rows, twice as many again while an INNER join or a filter drops
/// some, up to [`JOIN_ROW_CEILING`]. An unbounded window fetches the ceiling
/// at once.
///
/// [`JOIN_ROW_CEILING`]: crate::collection::search::query::JOIN_ROW_CEILING
struct BaseFetch {
    /// Base rows the next fetch asks for.
    rows: usize,
    /// Joined rows needed (the ceiling when unbounded).
    row_budget: usize,
}

impl BaseFetch {
    const CEILING: usize = crate::collection::search::query::JOIN_ROW_CEILING;

    fn new(row_budget: usize) -> Self {
        let rows = if row_budget < Self::CEILING {
            row_budget.max(1)
        } else {
            Self::CEILING
        };
        Self { rows, row_budget }
    }

    /// Whether the joined rows a fetch of `base_len` base rows gave are the
    /// answer: the window is unbounded, it is filled, or no base row is left.
    fn is_enough(&self, base_len: usize, joined_len: usize) -> bool {
        let unbounded = self.row_budget >= Self::CEILING;
        let exhausted = base_len < self.rows || self.rows >= Self::CEILING;
        unbounded || joined_len >= self.row_budget || exhausted
    }

    /// The next fetch: twice as many base rows, up to the ceiling.
    fn grow(&mut self) {
        self.rows = self.rows.saturating_mul(2).min(Self::CEILING);
    }
}
