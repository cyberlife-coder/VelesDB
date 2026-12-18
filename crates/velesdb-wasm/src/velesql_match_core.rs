//! MATCH rows shaped as core's `MatchResult`: `bindings`, `depth`,
//! `projected` — the rows of REST `POST /collections/{name}/match`.
//!
//! `executeQuery` returns one alias-keyed object per row and leaves the
//! RETURN projection to the caller. This module runs the same MATCH (same
//! read gate, same walk, same ORDER BY and LIMIT) and shapes each row the
//! way core's `project_properties` does, reusing core's own RETURN item
//! parser so both builds read RETURN alike:
//!
//! - `alias.property` projects under the item's `AS` alias, else its text;
//!   `alias.id` is the element id; a relationship alias reads the traversed
//!   edge's properties; an absent property leaves the key out.
//! - a bare node alias projects every payload property as `alias.key`, plus
//!   `alias.id`; `*` does so for every bound node.
//! - `similarity()` projects the row's score under `similarity()`, and the
//!   row carries it as `score`, when the MATCH computes one: a WHERE
//!   `similarity()` leaf or a query vector ([`crate::velesql_match_score`]).
//!
//! `bindings` holds the explicitly aliased nodes only, each id its exact
//! decimal string as REST `/match` sends it (`MatchQueryResultItem`), and
//! `depth` the number of relationships walked, as in core. `projected`
//! keeps core's VelesQL row contract, shared with `executeQuery` and REST
//! `/query`: an `alias.id` there is a number.

use std::collections::HashMap;

use velesdb_core::api_types::serde_id;
use velesdb_core::velesql::json_path::payload_path;
use velesdb_core::velesql::{
    parse_projection_item, Parser, ProjectionItem, QueryValidator, ReturnClause, ReturnItem,
};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::velesql_match_orderby::{BoundElement, MatchBinding, MatchCandidate};
pub(crate) use crate::velesql_match_score::MatchScoring;
use crate::velesql_value::parse_params;

/// Runs the MATCH in `sql` and returns its rows in core's shape; with
/// `scoring`, as REST `/match` does with a query vector and threshold.
///
/// # Errors
///
/// Returns an error when `sql` does not parse or validate, is not a MATCH,
/// `params_json` is not a JSON object, the read gate denies a collection,
/// `scoring` is invalid for the collection, or the MATCH itself fails.
pub(crate) fn execute_match_rows(
    db: &mut DatabaseInner,
    sql: &str,
    params_json: Option<&str>,
    scoring: Option<MatchScoring>,
) -> Result<Vec<serde_json::Value>, ExecError> {
    let query = parse_match(sql)?;
    let params = parse_params(params_json)?;
    match_rows(db, &query, &params, scoring.as_ref())
}

/// [`execute_match_rows`] on the handle of `collection`: the MATCH of REST
/// `POST /collections/{name}/match`, which reads that collection alone.
/// Core's handle rule decides it ([`velesdb_core::velesql::scope_to_collection`],
/// the rule core's collection handles read by): a node `@collection` naming
/// another collection is refused before anything is read, and the MATCH
/// walks `collection` whatever a `_collection` parameter names.
///
/// # Errors
///
/// [`execute_match_rows`]'s errors, and core's `VELES-010` refusal of a
/// MATCH that reads another collection.
pub(crate) fn execute_collection_match_rows(
    db: &mut DatabaseInner,
    collection: &str,
    sql: &str,
    params_json: Option<&str>,
    scoring: Option<MatchScoring>,
) -> Result<Vec<serde_json::Value>, ExecError> {
    let parsed = parse_match(sql)?;
    let query = velesdb_core::velesql::scope_to_collection(&parsed, collection)?;
    let mut params = parse_params(params_json)?;
    params.insert(
        velesdb_core::velesql::COLLECTION_PARAM.to_string(),
        serde_json::json!(collection),
    );
    match_rows(db, &query, &params, scoring.as_ref())
}

/// `sql` parsed and validated as core validates it.
fn parse_match(sql: &str) -> Result<velesdb_core::velesql::Query, ExecError> {
    let query = Parser::parse(sql).map_err(velesdb_core::Error::from)?;
    QueryValidator::validate(&query).map_err(velesdb_core::Error::from)?;
    Ok(query)
}

/// The rows of the MATCH `query`, behind its read gate, in core's shape.
fn match_rows(
    db: &mut DatabaseInner,
    query: &velesdb_core::velesql::Query,
    params: &crate::velesql_value::Params,
    scoring: Option<&MatchScoring>,
) -> Result<Vec<serde_json::Value>, ExecError> {
    let Some(clause) = query.match_clause.as_ref() else {
        return Err(ExecError::refused(
            "executeMatch runs MATCH statements only; use executeQuery",
        ));
    };
    let candidates = crate::velesql_graph::match_candidates_gated(db, query, params, scoring)?;
    Ok(candidates
        .iter()
        .map(|c| core_row(c, &clause.return_clause))
        .collect())
}

fn core_row(candidate: &MatchCandidate, return_clause: &ReturnClause) -> serde_json::Value {
    let binding = &candidate.binding;
    let bindings: serde_json::Map<String, serde_json::Value> = binding
        .nodes
        .iter()
        .filter_map(|n| Some((n.alias.clone()?, serde_id::id_to_json(n.id))))
        .collect();
    let mut projected = HashMap::new();
    for item in &return_clause.items {
        project_item(binding, candidate.score, item, &mut projected);
    }
    let mut row = serde_json::json!({
        "bindings": bindings,
        "depth": binding.edges.len(),
        "projected": projected,
    });
    if let Some(score) = candidate.score {
        row["score"] = serde_json::json!(score);
    }
    row
}

fn project_item(
    binding: &MatchBinding,
    score: Option<f32>,
    item: &ReturnItem,
    projected: &mut HashMap<String, serde_json::Value>,
) {
    match parse_projection_item(&item.expression) {
        ProjectionItem::Wildcard => {
            for node in binding.nodes.iter().filter(|n| n.alias.is_some()) {
                project_all(node, projected);
            }
        }
        // Core inserts the score under `similarity()`, whatever the item's
        // alias; other functions project nothing.
        ProjectionItem::FunctionCall("similarity") => {
            if let Some(score) = score {
                projected.insert("similarity()".to_string(), serde_json::json!(score));
            }
        }
        ProjectionItem::FunctionCall(_) => {}
        ProjectionItem::PropertyPath { alias, property } => {
            let value = if let Some(node) = find(&binding.nodes, alias) {
                element_property(node, property)
            } else if let Some(edge) = find(&binding.edges, alias) {
                edge_property(edge, property)
            } else {
                return;
            };
            if let Some(value) = value {
                projected.insert(projection_key(item), value);
            }
        }
        ProjectionItem::BareAlias(alias) => {
            if let Some(node) = find(&binding.nodes, alias) {
                project_all(node, projected);
            }
        }
        // A RETURN form core adds later projects nothing here until it is
        // mirrored, rather than a guess.
        _ => {}
    }
}

/// The element bound to `alias`, if any.
fn find<'b>(elements: &'b [BoundElement], alias: &str) -> Option<&'b BoundElement> {
    elements.iter().find(|e| e.alias.as_deref() == Some(alias))
}

/// Core's `element_property`: `id` is the element id, whatever the payload
/// holds; any other property is a (dot-nested) path in the payload.
fn element_property(element: &BoundElement, property: &str) -> Option<serde_json::Value> {
    if property == "id" {
        return Some(crate::js_value::row_id_json(element.id));
    }
    let payload = element.payload.as_ref()?;
    payload_path(payload, property).cloned()
}

/// Core's `projected_edge_property`: a relationship's `id` leaves as its
/// decimal string (a derived edge id is hashed, routinely above 2^53); any
/// other property reads as on a node.
fn edge_property(edge: &BoundElement, property: &str) -> Option<serde_json::Value> {
    if property == "id" {
        return Some(velesdb_core::api_types::serde_id::id_to_json(edge.id));
    }
    element_property(edge, property)
}

/// Core's `project_all_node_properties`: every payload property but `id`
/// under `alias.key`, then the node id under `alias.id`.
fn project_all(node: &BoundElement, projected: &mut HashMap<String, serde_json::Value>) {
    let Some(alias) = node.alias.as_deref() else {
        return;
    };
    if let Some(serde_json::Value::Object(map)) = &node.payload {
        for (key, value) in map.iter().filter(|(key, _)| key.as_str() != "id") {
            projected.insert(format!("{alias}.{key}"), value.clone());
        }
    }
    projected.insert(format!("{alias}.id"), crate::js_value::row_id_json(node.id));
}

/// Core's `projection_key`: the item's `AS` alias, else its expression.
fn projection_key(item: &ReturnItem) -> String {
    item.alias
        .clone()
        .unwrap_or_else(|| item.expression.clone())
}

#[cfg(test)]
#[path = "velesql_match_core_tests.rs"]
mod tests;
