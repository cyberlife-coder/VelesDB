//! Finalizes vector GROUP BY rows under the native SELECT pipeline order.

use velesdb_core::point::{Point, SearchResult};
use velesdb_core::velesql::distinct_evaluator::apply_group_distinct;
use velesdb_core::velesql::window_evaluator::evaluate_statement_windows;
use velesdb_core::velesql::{project_vector_group, DistinctMode, GroupOutput, SelectStatement};

use crate::exec_error::ExecError;
use crate::velesql_orderby::{OrderContext, RowOrder};
use crate::velesql_result::QueryResultRow;

/// Deduplicates the selected group fields before computing ranks. Statement
/// ordering and paging retain the fields that the final projection omits.
pub(crate) fn project_groups(
    stmt: &SelectStatement,
    groups: Vec<GroupOutput>,
    higher_is_better: bool,
    score_higher_first: bool,
) -> Result<Vec<QueryResultRow>, ExecError> {
    let stmt = stmt
        .order_by_aggregates_as_fields()
        .map_err(velesdb_core::Error::from)?;
    let mut results = groups.into_iter().map(group_result).collect();
    if stmt.distinct == DistinctMode::All {
        results = apply_group_distinct(results, &stmt.columns);
    }
    let mut order = RowOrder::prepare(
        &stmt,
        &results,
        &OrderContext::without_vectors(higher_is_better),
    )?;
    evaluate_statement_windows(
        &stmt,
        &mut results,
        &mut order.window,
        &[],
        score_higher_first,
    );
    let page = crate::velesql_select::page_search_rows(&stmt, results, order);
    page.iter()
        .map(|row| {
            let value = project_vector_group(row, &stmt.columns, crate::js_value::row_id_json);
            QueryResultRow::from_projected(row.point.id, row.score, &value)
        })
        .collect()
}

fn group_result(group: GroupOutput) -> SearchResult {
    SearchResult::new(
        Point::new(group.id, Vec::new(), Some(group.row)),
        group.score,
    )
}

#[cfg(test)]
#[path = "velesql_vector_group_tests.rs"]
mod tests;
