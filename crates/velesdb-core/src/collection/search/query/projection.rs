//! SQL projection engine for VelesQL SELECT expressions.
//!
//! Applies `SelectColumns` to `SearchResult` rows, producing JSON objects
//! with only the requested fields. Used by the query pipeline after
//! post-processing (DISTINCT, ORDER BY, LIMIT).

use crate::point::SearchResult;
use crate::velesql::row_projection::{project_compound_row, project_single};
use crate::velesql::{project_vector_group, SelectColumns};

/// Projects a list of `SearchResult` according to the parsed SELECT expressions.
///
/// Returns `serde_json::Value::Object` rows with only the requested fields.
/// Reading the `id` column yields the system point ID. A wildcard also uses
/// the point ID for `id` when the payload contains that name. An explicit
/// output such as `a AS id` can replace `id` in the projected object.
#[must_use]
pub fn project_results(
    results: &[SearchResult],
    select_exprs: &SelectColumns,
) -> Vec<serde_json::Value> {
    results
        .iter()
        .map(|r| project_single(r, select_exprs))
        .collect()
}

/// Projects rows returned by executing `query`, including independent
/// positional values produced by a compound SELECT.
#[must_use]
pub fn project_query_results(
    results: &[SearchResult],
    query: &crate::velesql::Query,
) -> Vec<serde_json::Value> {
    let query = &*crate::velesql::resolve_names(query);
    if query.compound.is_none() {
        let project = if query.select.is_vector_group_by() {
            |row: &SearchResult, columns: &SelectColumns| {
                project_vector_group(row, columns, serde_json::Value::from)
            }
        } else {
            project_single
        };
        return results
            .iter()
            .map(|row| project(row, &query.select.columns))
            .collect();
    }
    crate::velesql::project_query_rows(query, results, project_compound_row)
        .map(|(_, output)| output)
        .collect()
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;
