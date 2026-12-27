//! Aggregation execution for the WASM VelesQL executor (S4-13).
//!
//! Groups a scanned row set with core's engine-shared
//! [`Grouper`] — the same group set, group
//! rows, aggregates and HAVING verdicts as core — then orders the groups.
//! When GROUP BY is absent, all matching rows collapse into a single group
//! (implicit global group).
//!
//! A DISTINCT without aggregates is not handled here: it runs in the plain
//! SELECT pipeline through core's `apply_distinct`, which honours ORDER BY and
//! the default LIMIT (`velesql_select::finalize_plain`).
//!
//! # Layer contract
//!
//! The caller hands us the full scanned row set (after WHERE), then this
//! module groups it. Vector / similarity / fusion concerns live outside.

use velesdb_core::velesql::{
    GroupInput, GroupOutput, Grouper, HavingClause, HavingCondition, SelectColumns, SelectStatement,
};

use crate::exec_error::ExecError;
use crate::velesql_result::QueryResultRow;
use crate::velesql_scan::OwnedScanRow;
use crate::velesql_value::Params;

/// Returns true if the SELECT uses any aggregation / GROUP BY / HAVING
/// feature that needs post-processing beyond the raw scan.
pub(crate) fn needs_aggregation_pipeline(stmt: &SelectStatement) -> bool {
    stmt.group_by.is_some() || stmt.having.is_some() || has_aggregate_columns(&stmt.columns)
}

/// Returns true if the SELECT column list contains any aggregate function.
pub(crate) fn has_aggregate_columns(cols: &SelectColumns) -> bool {
    match cols {
        SelectColumns::Aggregations(a) => !a.is_empty(),
        SelectColumns::Mixed { aggregations, .. }
        | SelectColumns::MixedWithTypedWindows { aggregations, .. } => !aggregations.is_empty(),
        _ => false,
    }
}

/// Groups `rows`, applies HAVING, then orders and pages the groups: a vector
/// GROUP BY's as core does its search results (`velesql_vector_group`), any
/// other aggregate's by core's `SelectStatement::window_groups`.
/// `higher_is_better` is the collection metric's direction.
///
/// # Errors
///
/// Returns an error for an unbound HAVING parameter, a HAVING threshold that
/// is not a number (`V018`), more groups than `WITH (max_groups = N)` allows,
/// or an ORDER BY the grouped rows cannot be sorted by.
pub(crate) fn apply(
    stmt: &SelectStatement,
    rows: &[OwnedScanRow],
    params: &Params,
    higher_is_better: bool,
) -> Result<Vec<QueryResultRow>, ExecError> {
    let score_higher_first =
        crate::velesql_project::primary_score_higher_first(stmt, higher_is_better, || {
            rows.iter().any(|row| row.vector_scored)
        });
    let groups = group_rows(stmt, rows, params, score_higher_first)?;
    if stmt.is_vector_group_by() {
        return crate::velesql_vector_group::project_groups(
            stmt,
            groups,
            higher_is_better,
            score_higher_first,
        );
    }
    let groups = groups.into_iter().map(|group| group.row).collect();
    stmt.window_groups(groups)
        .map_err(velesdb_core::Error::from)?
        .into_iter()
        .map(QueryResultRow::synthetic)
        .collect()
}

/// The groups of `rows`, HAVING (its parameters bound from `params`)
/// applied, in the grouper's order.
fn group_rows(
    stmt: &SelectStatement,
    rows: &[OwnedScanRow],
    params: &Params,
    higher_is_better: bool,
) -> Result<Vec<GroupOutput>, ExecError> {
    let having = stmt
        .having
        .as_ref()
        .map(|having| bind_having(having, params))
        .transpose()?;
    let mut grouper = Grouper::new(stmt, having.as_ref(), higher_is_better)?;
    // Id order, as core feeds its grouper: a float SUM or AVG then adds its
    // values in the same order in both engines.
    let mut ordered: Vec<_> = rows.iter().collect();
    ordered.sort_unstable_by_key(|row| row.id);
    for row in ordered {
        grouper.push(GroupInput::new(row.id, row.score, row.payload.as_ref()))?;
    }
    if stmt.is_vector_group_by() {
        // Vector groups may collapse under DISTINCT before their windows run.
        Ok(grouper.finish())
    } else {
        Ok(grouper.finish_with_windows(stmt.columns.window_functions()))
    }
}

/// `having` with each threshold parameter bound from `params`.
fn bind_having(having: &HavingClause, params: &Params) -> Result<HavingClause, ExecError> {
    let conditions = having
        .conditions
        .iter()
        .map(|condition| {
            Ok(HavingCondition {
                aggregate: condition.aggregate.clone(),
                operator: condition.operator,
                // Core's binder, as core's HAVING binds it: the [`Grouper`]
                // then refuses (`V018`) a threshold that is not a number, in
                // both engines.
                value: velesdb_core::velesql::bind_value(&condition.value, params)?,
            })
        })
        .collect::<Result<Vec<_>, ExecError>>()?;
    Ok(HavingClause {
        conditions,
        operators: having.operators.clone(),
    })
}

#[cfg(test)]
#[path = "velesql_aggregate_unit_tests.rs"]
mod unit_tests;
