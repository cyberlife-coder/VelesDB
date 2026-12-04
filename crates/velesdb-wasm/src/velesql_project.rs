//! Column projection + window-function bridge for the WASM SELECT pipeline (#3b).
//!
//! Mirrors velesdb-core's projection engine so `SELECT col`, `SELECT col AS
//! alias`, `SELECT *`, and window functions behave identically to the REST
//! surface — instead of always emitting `id + score + full payload`:
//!
//! - [`to_search_results`] adapts the WASM `OwnedScanRow`s into core
//!   [`SearchResult`] values (the type the window evaluator and the projection
//!   logic consume).
//! - [`inject_window_functions`] runs core's
//!   [`velesdb_core::velesql::window_evaluator::evaluate`], which injects each
//!   window alias (`ROW_NUMBER`/`RANK`/`DENSE_RANK`) into the row payload
//!   **before** ORDER BY/projection, matching the core pipeline position.
//! - [`project`] reproduces `projection::project_single`'s column extraction.
//!   That function lives in `velesdb_core::collection`, which is gated behind
//!   the `persistence` feature WASM never enables, so it cannot be called
//!   directly; this module mirrors its semantics field-for-field to keep the
//!   output identical (`id`-precedence, dotted-path lookup, alias handling,
//!   similarity-score materialization, window-alias dedup).

use velesdb_core::point::{Point, SearchResult};
use velesdb_core::velesql::json_path::payload_path;
use velesdb_core::velesql::window_evaluator::WindowInputs;

use crate::js_value::row_id_json;
use velesdb_core::velesql::{
    Column, SelectColumns, SelectStatement, SimilarityScoreExpr, WindowFunction,
};

use crate::exec_error::ExecError;
use crate::velesql_result::QueryResultRow;
use crate::velesql_scan::OwnedScanRow;

type JsonMap = serde_json::Map<String, serde_json::Value>;

/// Adapts scanned rows into core [`SearchResult`]s.
///
/// A vector-scored row carries its score as its `vector_score` component, as
/// core tags it (`tag_vector_component_scores`): `vector_score` then reads it
/// and a component it lacks (`bm25_score`) reads 0.0. Any other row carries no
/// breakdown. The vector is left empty: the WASM finalize path has already
/// scored every row, and neither projection nor window evaluation reads
/// `point.vector`.
pub(crate) fn to_search_results(rows: Vec<OwnedScanRow>) -> Vec<SearchResult> {
    rows.into_iter()
        .map(|row| {
            let point = Point::new(row.id, Vec::new(), row.payload);
            if row.vector_scored {
                let components = std::iter::once(("vector_score", row.score)).collect();
                SearchResult::with_component_scores(point, row.score, components)
            } else {
                SearchResult::new(point, row.score)
            }
        })
        .collect()
}

/// Runs core window evaluation, injecting window-function aliases into each
/// row payload before ORDER BY / projection. No-op when the SELECT has none.
/// `higher_is_better` describes the collection metric. The rows and the
/// fusion strategy determine the direction of the score used by the window.
pub(crate) fn inject_window_functions(
    stmt: &SelectStatement,
    results: &mut [SearchResult],
    inputs: &mut WindowInputs,
    rank_inputs: &[String],
    higher_is_better: bool,
) -> Result<(), ExecError> {
    let Some(window_functions) = extract_window_functions(&stmt.columns) else {
        return Ok(());
    };
    // A dense score follows the metric. Sparse, BM25 and mixed-branch
    // scores are relevance; only homogeneous score-preserving fusion can
    // return distances without tagging them as a vector component.
    let higher_is_better = higher_is_better
        || match crate::velesql_fused::find_fused_search(stmt.where_clause.as_ref()) {
            Some(fused) => {
                use velesdb_core::fusion::ScoreDirection::{HigherIsBetter, LowerIsBetter};
                fused
                    .fusion
                    .near_fused_strategy()
                    .fused_direction(&[LowerIsBetter])
                    == HigherIsBetter
            }
            None => !results.iter().any(|row| row.component_scores.is_some()),
        };
    Ok(
        velesdb_core::velesql::window_evaluator::evaluate_compound_windows_with_score_direction(
            results,
            window_functions,
            inputs,
            rank_inputs,
            higher_is_better,
        )?,
    )
}

/// Returns the window functions in a `SELECT` list, if any (mirrors core's
/// `Collection::extract_window_functions`).
fn extract_window_functions(columns: &SelectColumns) -> Option<&[WindowFunction]> {
    match columns {
        SelectColumns::Mixed {
            window_functions, ..
        } if !window_functions.is_empty() => Some(window_functions),
        _ => None,
    }
}

/// Projects each result by the SELECT column list, preserving the real `id` /
/// `score` for the JS getters.
pub(crate) fn project(
    stmt: &SelectStatement,
    results: &[SearchResult],
) -> Result<Vec<QueryResultRow>, ExecError> {
    results
        .iter()
        .map(|result| {
            let row = project_single(result, &stmt.columns);
            QueryResultRow::from_projected(result.point.id, result.score, &row)
        })
        .collect()
}

/// Projects a compound with its positional output schema.
pub(crate) fn project_compound(
    query: &velesdb_core::velesql::Query,
    rows: &[SearchResult],
) -> Result<Vec<QueryResultRow>, ExecError> {
    velesdb_core::velesql::project_query_rows(query, rows, project_single)
        .map(|(result, row)| QueryResultRow::from_projected(result.point.id, result.score, &row))
        .collect()
}

/// Projects one result into a JSON row — mirror of `projection::project_single`.
fn project_single(result: &SearchResult, columns: &SelectColumns) -> serde_json::Value {
    match columns {
        SelectColumns::All | SelectColumns::QualifiedWildcard(_) => project_wildcard(result),
        SelectColumns::Columns(cols) => project_columns(result, cols),
        SelectColumns::SimilarityScore(expr) => project_similarity_only(result, expr),
        // Aggregations are handled by the aggregation pipeline, not here.
        SelectColumns::Aggregations(_) => serde_json::Value::Object(JsonMap::new()),
        SelectColumns::Mixed {
            columns,
            similarity_scores,
            qualified_wildcards,
            window_functions,
            ..
        } => project_mixed(
            result,
            columns,
            similarity_scores,
            qualified_wildcards,
            window_functions,
        ),
        // `SelectColumns` is non_exhaustive; an unknown future variant falls
        // back to the wildcard shape (id + payload) rather than dropping rows.
        _ => project_wildcard(result),
    }
}

/// `SELECT *` / `alias.*`: `{id, ...payload}` (excludes the score).
fn project_wildcard(result: &SearchResult) -> serde_json::Value {
    let mut map = JsonMap::new();
    insert_wildcard_fields(&mut map, result, &[]);
    serde_json::Value::Object(map)
}

/// `SELECT col1, col2 [AS alias]`: only the named fields.
fn project_columns(result: &SearchResult, columns: &[Column]) -> serde_json::Value {
    let mut map = JsonMap::new();
    insert_named_columns(&mut map, result, columns, &[]);
    serde_json::Value::Object(map)
}

/// `SELECT similarity() [AS alias]`: the score only.
fn project_similarity_only(result: &SearchResult, expr: &SimilarityScoreExpr) -> serde_json::Value {
    let mut map = JsonMap::new();
    let key = expr.alias.as_deref().unwrap_or("similarity");
    map.insert(key.to_string(), score_value(result));
    serde_json::Value::Object(map)
}

/// Mixed projection: qualified wildcards + columns + similarity scores +
/// window functions (window aliases were injected into the payload upstream).
fn project_mixed(
    result: &SearchResult,
    columns: &[Column],
    similarity_scores: &[SimilarityScoreExpr],
    qualified_wildcards: &[String],
    window_functions: &[WindowFunction],
) -> serde_json::Value {
    let mut map = JsonMap::new();
    let window_aliases: Vec<&str> = window_functions.iter().map(window_alias).collect();
    if !qualified_wildcards.is_empty() {
        insert_wildcard_fields(&mut map, result, &window_aliases);
    }
    insert_named_columns(&mut map, result, columns, window_functions);
    for expr in similarity_scores {
        let key = expr.alias.as_deref().unwrap_or("similarity");
        map.insert(key.to_string(), score_value(result));
    }
    for wf in window_functions {
        let alias = window_alias(wf);
        let value = payload_field(result, alias).unwrap_or(serde_json::Value::Null);
        map.insert(alias.to_string(), value);
    }
    serde_json::Value::Object(map)
}

/// Inserts `id` + every payload field, skipping any key shadowed by a
/// window-function alias.
fn insert_wildcard_fields(map: &mut JsonMap, result: &SearchResult, skip: &[&str]) {
    map.insert("id".to_string(), row_id_json(result.point.id));
    if let Some(serde_json::Value::Object(payload)) = result.point.payload.as_ref() {
        for (k, v) in payload {
            if k != "id" && !skip.contains(&k.as_str()) {
                map.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Inserts each named column under its alias (or its own name).
fn insert_named_columns(
    map: &mut JsonMap,
    result: &SearchResult,
    columns: &[Column],
    windows: &[WindowFunction],
) {
    for (col, value) in WindowInputs::selected_columns(result, columns, windows) {
        let key = col.alias.as_deref().unwrap_or(&col.name);
        let value = if col.name == "id" {
            row_id_json(result.point.id)
        } else {
            value
        };
        map.insert(key.to_string(), value);
    }
}

/// Looks up a (possibly dotted) payload field.
fn payload_field(result: &SearchResult, path: &str) -> Option<serde_json::Value> {
    let payload = result.point.payload.as_ref()?;
    payload_path(payload, path).cloned()
}

/// The materialized search score as a JSON number.
fn score_value(result: &SearchResult) -> serde_json::Value {
    serde_json::Value::from(f64::from(result.score))
}

/// The output alias of a window function.
fn window_alias(wf: &WindowFunction) -> &str {
    wf.alias
        .as_deref()
        .unwrap_or_else(|| wf.function_type.default_alias())
}

#[cfg(test)]
#[path = "velesql_project_tests.rs"]
mod tests;
