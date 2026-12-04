//! Materialize the visible SELECT fields of a search hit or vector group.

use crate::point::SearchResult;
use crate::velesql::json_path::column_value;
use crate::velesql::window_evaluator::{grouped_search_field, WindowInputs};
use crate::velesql::{
    MixedProjectionRef, SelectColumns, SimilarityScoreExpr, WindowFunctionRef, WindowFunctions,
};

// The set executor has already aligned every operand by SELECT position.
#[cfg(feature = "persistence")]
pub(crate) fn project_compound_row(
    row: &SearchResult,
    columns: &SelectColumns,
) -> serde_json::Value {
    let mut output = project_single(row, columns);
    let aggregates = match columns {
        SelectColumns::Aggregations(items) => &items[..],
        _ => columns
            .mixed_projection()
            .map_or(&[][..], |m| m.aggregations),
    };
    if let Some(map) = output.as_object_mut() {
        insert_group_aggregates(map, row, aggregates);
    }
    output
}

/// Projects a single `SearchResult` into a JSON row.
#[cfg(feature = "persistence")]
pub(crate) fn project_single(
    result: &SearchResult,
    select_exprs: &SelectColumns,
) -> serde_json::Value {
    project_row(result, select_exprs, false, serde_json::Value::from)
}

/// Project a finished vector group using its published aggregate and group keys.
/// `encode_id` controls the JSON representation of the representative point's
/// identifier when a wildcard or a named column selects it. JavaScript clients
/// can preserve integers beyond their exact numeric range.
#[must_use]
pub fn project_vector_group(
    row: &SearchResult,
    columns: &SelectColumns,
    encode_id: fn(u64) -> serde_json::Value,
) -> serde_json::Value {
    project_row(row, columns, true, encode_id)
}

fn project_row(
    result: &SearchResult,
    select_exprs: &SelectColumns,
    vector_group: bool,
    encode_id: fn(u64) -> serde_json::Value,
) -> serde_json::Value {
    match select_exprs {
        SelectColumns::Columns(cols) => project_columns(result, cols, vector_group, encode_id),
        SelectColumns::SimilarityScore(expr) => project_similarity_only(result, expr),
        SelectColumns::Aggregations(aggregations) => {
            let mut map = serde_json::Map::new();
            if vector_group {
                insert_group_aggregates(&mut map, result, aggregations);
            }
            serde_json::Value::Object(map)
        }
        _ => select_exprs.mixed_projection().map_or_else(
            || project_wildcard(result, encode_id),
            |mixed| project_mixed(result, mixed, vector_group, encode_id),
        ),
    }
}

/// `SELECT *` or `SELECT alias.*`: returns `{id, ...payload_fields}`.
///
/// Excludes vectors and similarity score. Use `SELECT similarity() AS score, *`
/// to include the score explicitly.
fn project_wildcard(
    result: &SearchResult,
    encode_id: fn(u64) -> serde_json::Value,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("id".to_string(), encode_id(result.point.id));

    if let Some(serde_json::Value::Object(payload_map)) = result.point.payload.as_ref() {
        for (k, v) in payload_map {
            if k != "id" {
                map.insert(k.clone(), v.clone());
            }
        }
    }

    serde_json::Value::Object(map)
}

/// `SELECT col1, col2 [AS alias]`: extracts only named fields.
fn project_columns(
    result: &SearchResult,
    columns: &[crate::velesql::Column],
    vector_group: bool,
    encode_id: fn(u64) -> serde_json::Value,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();

    for col in columns {
        let output_key = col.alias.as_deref().unwrap_or(&col.name);
        let value = if col.name == "id" {
            encode_id(result.point.id)
        } else if vector_group {
            grouped_search_field(result, &col.name)
        } else {
            column_value(result, &col.name)
        };
        map.insert(output_key.to_string(), value);
    }

    serde_json::Value::Object(map)
}

/// `SELECT similarity() [AS alias]`: materializes the score only.
fn project_similarity_only(result: &SearchResult, expr: &SimilarityScoreExpr) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    let key = expr.alias.as_deref().unwrap_or("similarity");
    map.insert(
        key.to_string(),
        serde_json::Value::from(f64::from(result.score)),
    );
    serde_json::Value::Object(map)
}

/// Mixed projection: columns + similarity scores + qualified wildcards + window functions.
///
/// Window function values were injected into the row's payload by
/// [`crate::velesql::window_evaluator`]. The wildcard-expansion step below
/// therefore must skip keys that correspond to window-function aliases —
/// otherwise those values would be read from the payload twice (once by
/// wildcard expansion, once by the explicit window-function loop). The final
/// value would still be correct (the explicit loop wins), but the extra
/// copy is pointless and mis-signals in reviews as suspicious dedup.
fn project_mixed(
    result: &SearchResult,
    mixed: MixedProjectionRef<'_>,
    vector_group: bool,
    encode_id: fn(u64) -> serde_json::Value,
) -> serde_json::Value {
    let MixedProjectionRef {
        columns,
        similarity_scores,
        qualified_wildcards,
        window_functions,
        ..
    } = mixed;
    let mut map = serde_json::Map::new();

    // Pre-compute the set of window-function aliases so wildcard expansion
    // can skip them in O(1) per payload key.
    let window_aliases: rustc_hash::FxHashSet<&str> = window_functions
        .iter()
        .map(WindowFunctionRef::output_name)
        .collect();

    if !qualified_wildcards.is_empty() {
        insert_qualified_wildcards(&mut map, result, &window_aliases, encode_id);
    }
    if vector_group {
        for (col, value) in WindowInputs::selected_group_columns(result, columns, window_functions)
        {
            let value = if col.name == "id" {
                encode_id(result.point.id)
            } else {
                value
            };
            map.insert(col.alias.as_ref().unwrap_or(&col.name).clone(), value);
        }
        insert_group_aggregates(&mut map, result, mixed.aggregations);
    } else {
        insert_named_columns(&mut map, result, columns, window_functions);
    }
    insert_similarity_scores(&mut map, result, similarity_scores);
    insert_window_values(&mut map, result, window_functions);

    serde_json::Value::Object(map)
}

fn insert_group_aggregates(
    output: &mut serde_json::Map<String, serde_json::Value>,
    row: &SearchResult,
    aggregations: &[crate::velesql::AggregateFunction],
) {
    for agg in aggregations {
        let key = agg.result_key();
        let value = row
            .point
            .payload
            .as_ref()
            .and_then(|p| p.get(&key))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        output.insert(key, value);
    }
}

/// Expand a qualified wildcard (`c.*`) into id + every payload field, skipping
/// any key shadowed by a window-function alias.
fn insert_qualified_wildcards(
    map: &mut serde_json::Map<String, serde_json::Value>,
    result: &SearchResult,
    window_aliases: &rustc_hash::FxHashSet<&str>,
    encode_id: fn(u64) -> serde_json::Value,
) {
    map.insert("id".to_string(), encode_id(result.point.id));
    if let Some(serde_json::Value::Object(payload_map)) = result.point.payload.as_ref() {
        for (k, v) in payload_map {
            if k != "id" && !window_aliases.contains(k.as_str()) {
                map.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Insert each explicitly named column (honouring its alias).
fn insert_named_columns(
    map: &mut serde_json::Map<String, serde_json::Value>,
    result: &SearchResult,
    columns: &[crate::velesql::Column],
    windows: WindowFunctions<'_>,
) {
    for (col, value) in WindowInputs::selected_projection_columns(result, columns, windows) {
        let output_key = col.alias.as_deref().unwrap_or(&col.name);
        map.insert(output_key.to_string(), value);
    }
}

/// Insert similarity-score expressions (all resolve to the result score).
fn insert_similarity_scores(
    map: &mut serde_json::Map<String, serde_json::Value>,
    result: &SearchResult,
    similarity_scores: &[SimilarityScoreExpr],
) {
    for expr in similarity_scores {
        let key = expr.alias.as_deref().unwrap_or("similarity");
        map.insert(
            key.to_string(),
            serde_json::Value::from(f64::from(result.score)),
        );
    }
}

/// Insert window-function values (injected into the payload by the window
/// evaluator). This is the single source of truth for window aliases —
/// wildcard expansion deliberately skips them.
fn insert_window_values(
    map: &mut serde_json::Map<String, serde_json::Value>,
    result: &SearchResult,
    window_functions: WindowFunctions<'_>,
) {
    for wf in window_functions.iter() {
        let alias = wf.output_name();
        let value = result
            .point
            .payload
            .as_ref()
            .and_then(|p| p.get(alias))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        map.insert(alias.to_string(), value);
    }
}
