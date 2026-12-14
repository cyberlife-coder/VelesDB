//! The rows of a browser MATCH: what WHERE reads of a bound path, the
//! signature that tells two paths of one binding apart, and the alias-keyed
//! row RETURN projects.
//!
//! Split out of `velesql_match.rs`, which walks the pattern, to keep each
//! module under the 500 NLOC cap.

use velesdb_core::velesql::NodePattern;

use crate::exec_error::ExecError;
use crate::graph_store::WasmGraphNode;
use crate::velesql_match_orderby::{BoundElement, MatchBinding, MatchCandidate};
use crate::velesql_result::QueryResultRow;

/// The payload a MATCH WHERE leaf reads, as core resolves its columns:
///
/// - `alias.prop` reads the element `alias` binds — a named node, or a named
///   relationship's properties (core's `edge_targets`);
/// - a bare column reads the walk's target, the last node bound (core's
///   `resolve_target_id`), by its own payload `target_own` — an annotation is
///   read through an alias only (core's `bound_alias`);
/// - `id` reads the element's id, whatever its payload holds.
///
/// Unnamed elements are not addressable. An alias wins a collision with a
/// target property of the same name.
pub(crate) fn where_scope(
    bound: &[(&NodePattern, u64, WasmGraphNode)],
    edges: &[BoundElement],
    target_own: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut map = match bound.last() {
        Some((_, id, _)) => with_id(target_own, *id),
        None => serde_json::Map::new(),
    };
    for (pattern, id, node) in bound {
        if let Some(alias) = &pattern.alias {
            map.insert(
                alias.clone(),
                serde_json::Value::Object(with_id(node.payload.as_ref(), *id)),
            );
        }
    }
    for edge in edges {
        if let Some(alias) = &edge.alias {
            map.insert(
                alias.clone(),
                serde_json::Value::Object(with_id(edge.payload.as_ref(), edge.id)),
            );
        }
    }
    serde_json::Value::Object(map)
}

/// The object of `payload` with `id` set to the element's id (a non-object
/// payload reads as empty).
fn with_id(
    payload: Option<&serde_json::Value>,
    id: u64,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = match payload {
        Some(serde_json::Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    map.insert("id".to_string(), crate::js_value::row_id_json(id));
    map
}

/// What makes two rows the same row: the binding of every named node and
/// named relationship, as core's `binding_signature` keys its dedup.
pub(crate) fn row_signature(
    bound: &[(&NodePattern, u64, WasmGraphNode)],
    edges: &[BoundElement],
) -> Vec<(u8, String, u64)> {
    let mut signature: Vec<(u8, String, u64)> = bound
        .iter()
        .filter_map(|(pattern, id, _)| Some((0, pattern.alias.clone()?, *id)))
        .chain(
            edges
                .iter()
                .filter_map(|edge| Some((1, edge.alias.clone()?, edge.id))),
        )
        .collect();
    signature.sort_unstable();
    signature.dedup();
    signature
}

// --- Row builders --------------------------------------------------------

/// The row of a match, keyed as core orders and returns it:
///
/// - the alias-keyed JSON holds each *named* node as every clause read it
///   (its annotated properties included);
/// - the `executeQuery` row carries the walk's target as its id and, as its
///   score, the row's score or else `1 / (hops + 1)` (core's
///   `match_results_to_search_results`);
/// - the ORDER BY tie-break baseline is core's `(target id, hops, edge ids)`
///   (`sort_match_baseline`).
pub(crate) fn build_match_row(
    bound: &[(&NodePattern, u64, WasmGraphNode)],
    edges: Vec<BoundElement>,
    score: Option<f32>,
) -> Result<MatchCandidate, ExecError> {
    let mut map = serde_json::Map::new();
    let mut nodes = Vec::with_capacity(bound.len());
    for (pattern, id, data) in bound {
        if let Some(alias) = &pattern.alias {
            map.insert(alias.clone(), node_json(*id, data));
        }
        nodes.push(BoundElement {
            alias: pattern.alias.clone(),
            id: *id,
            payload: data.payload.clone(),
        });
    }
    let target = bound.last().map_or(0, |(_, id, _)| *id);
    let hops = edges.len();
    let baseline: Vec<u64> = [target, hops as u64]
        .into_iter()
        .chain(edges.iter().map(|edge| edge.id))
        .collect();
    // A pattern's hop count fits a u16 exactly (and an f32 from it).
    let walk_score = 1.0 / (f32::from(u16::try_from(hops).unwrap_or(u16::MAX)) + 1.0);
    let value = serde_json::Value::Object(map);
    let row = QueryResultRow::synthetic(value.clone())?
        .with_id(target)
        .with_score(score.unwrap_or(walk_score));
    Ok(MatchCandidate {
        baseline,
        value,
        row,
        binding: MatchBinding { nodes, edges },
        score,
    })
}

/// Builds the JSON shape returned for a single MATCH-bound node.
///
/// Layout: payload fields are flattened at the alias root so the returned
/// object is symmetric with the MATCH WHERE scope (where `a.name` resolves
/// at the root of the alias — see [`where_scope`]). Without this
/// symmetry, `WHERE a.name = 'Alice'` filtered by root-level `name` but
/// the returned JSON required `a.payload.name` — a scope mismatch for JS
/// callers (Devin Review Finding O).
///
/// Collision rule: `id` and `labels` are reserved — the graph node id and
/// the node's own label list always win over any same-named payload key.
/// A MATCH targets the graph node identifier / label set, never a
/// coincidentally-named payload field.
fn node_json(id: u64, data: &WasmGraphNode) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if let Some(serde_json::Value::Object(obj)) = &data.payload {
        for (k, v) in obj {
            // Skip payload keys that would collide with reserved graph
            // identifiers; they are re-inserted authoritatively below.
            if k == "id" || k == "labels" {
                continue;
            }
            map.insert(k.clone(), v.clone());
        }
    }
    map.insert("id".to_string(), crate::js_value::row_id_json(id));
    map.insert("labels".to_string(), serde_json::json!(data.labels.clone()));
    serde_json::Value::Object(map)
}
