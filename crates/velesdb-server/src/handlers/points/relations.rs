//! Relation (graph edge) and TTL handlers for point-bearing collections.
//!
//! These endpoints work on **any** collection type (vector, graph, or metadata)
//! because edges live on the collection's embedded edge store, independently
//! of the payload/vector layer.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use velesdb_core::api_types::serde_id;
use velesdb_core::collection::graph::GraphEdge;
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::point::Point;

use crate::types::ErrorResponse;
use crate::AppState;

use super::super::helpers::{
    authorize_unscoped_read, auto_core_error_response, edge_removal_answer, error_response,
    get_collection_or_404, run_blocking,
};

use velesdb_core::EXPIRES_AT_KEY;

/// Request body for `POST /collections/{name}/relations`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RelateRequest {
    /// Source point ID.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    #[cfg_attr(feature = "openapi", schema(schema_with = serde_id::id_input_schema))]
    pub source: u64,
    /// Target point ID.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    #[cfg_attr(feature = "openapi", schema(schema_with = serde_id::id_input_schema))]
    pub target: u64,
    /// Relationship type label (e.g. `"KNOWS"`, `"RELATED_TO"`).
    pub rel_type: String,
    /// Optional edge properties.
    #[serde(default)]
    pub properties: serde_json::Value,
}

/// Response body for `POST /collections/{name}/relations`.
#[derive(Debug, Serialize, ToSchema)]
pub struct RelateResponse {
    /// Allocated edge ID.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub edge_id: u64,
}

/// A single relation edge in a response.
#[derive(Debug, Serialize, ToSchema)]
pub struct RelationEdge {
    /// Edge ID.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub id: u64,
    /// Source point ID.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub source: u64,
    /// Target point ID.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub target: u64,
    /// Relationship type label.
    pub rel_type: String,
    /// Edge properties (null when empty).
    pub properties: serde_json::Value,
}

/// Response body for `GET /collections/{name}/points/{id}/relations`.
#[derive(Debug, Serialize, ToSchema)]
pub struct RelationsResponse {
    /// Outgoing relation edges.
    pub edges: Vec<RelationEdge>,
    /// Total count.
    pub count: usize,
}

/// Request body for `PATCH /collections/{name}/points/{id}/ttl`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetTtlRequest {
    /// Number of seconds from now until this point expires.
    /// A value of `0` expires the point immediately.
    pub ttl_seconds: u64,
}

// ---------------------------------------------------------------------------
// Handler implementations
// ---------------------------------------------------------------------------

/// The `properties` coercion of [`relate_points`]: an object passes through,
/// `null` means none, anything else is the caller's error — split out so the
/// handler reads as its three phases (resolve, coerce, insert).
#[allow(clippy::result_large_err)]
fn relation_properties(
    value: &serde_json::Value,
) -> Result<std::collections::HashMap<String, serde_json::Value>, axum::response::Response> {
    match value {
        serde_json::Value::Object(map) => {
            Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        }
        serde_json::Value::Null => Ok(std::collections::HashMap::new()),
        _ => Err(error_response(
            StatusCode::BAD_REQUEST,
            "properties must be an object or null".to_string(),
        )),
    }
}

/// Create a relation edge between two points in a collection.
///
/// Works on vector, graph, and metadata collections alike.
/// The edge ID is auto-assigned; the response body carries the allocated value.
#[utoipa::path(
    post,
    path = "/collections/{name}/relations",
    params(("name" = String, Path, description = "Collection name")),
    request_body = RelateRequest,
    responses(
        (status = 201, description = "Relation created", body = RelateResponse),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 404, description = "Collection not found, or the source or target is not stored — an id with neither a vector nor a payload (VELES-022 NodeNotFound)", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    ),
    tag = "graph"
)]
pub async fn relate_points(
    Path(name): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(req): Json<RelateRequest>,
) -> axum::response::Response {
    let coll = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(r) => return r,
    };

    let properties = match relation_properties(&req.properties) {
        Ok(map) => map,
        Err(resp) => return resp,
    };

    // Edge allocation + insertion take write locks and persist — run them on
    // the blocking pool.
    match run_blocking(move || insert_edge_with_retry(&coll, &req, properties)).await {
        Ok(Ok(edge_id)) => (StatusCode::CREATED, Json(RelateResponse { edge_id })).into_response(),
        Ok(Err(r)) | Err(r) => r,
    }
}

/// Maximum collision retries before giving up on edge-ID allocation.
const MAX_EDGE_RETRIES: u32 = 1_000;

/// Assigns a collision-free edge ID and inserts the edge, retrying on `EdgeExists`.
///
/// Returns an `INTERNAL_SERVER_ERROR` response when [`MAX_EDGE_RETRIES`]
/// probes are all taken. [`next_edge_candidate`] keeps the probes in sparse
/// ID space, so this needs a collision on every one of them.
#[allow(clippy::result_large_err)]
fn insert_edge_with_retry(
    coll: &velesdb_core::collection::AnyCollection,
    req: &RelateRequest,
    properties: std::collections::HashMap<String, serde_json::Value>,
) -> Result<u64, axum::response::Response> {
    let mut next_id = coll.max_edge_id().map_or(1, next_edge_candidate);
    for _ in 0..MAX_EDGE_RETRIES {
        if coll.edge_exists(next_id) {
            next_id = next_edge_candidate(next_id);
            continue;
        }
        let edge = match GraphEdge::new(next_id, req.source, req.target, &req.rel_type) {
            Ok(e) => e.with_properties(properties.clone()),
            Err(e) => return Err(auto_core_error_response(&e)),
        };
        match coll.add_edge(edge) {
            Ok(()) => return Ok(next_id),
            Err(velesdb_core::Error::EdgeExists(_)) => {
                next_id = next_edge_candidate(next_id);
            }
            // Route through the shared error→status mapping (e.g.
            // NodeNotFound -> 404, not a generic 500) instead of collapsing
            // every non-EdgeExists error into Internal Server Error.
            Err(e) => return Err(auto_core_error_response(&e)),
        }
    }
    Err(error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "edge id allocation exhausted after too many retries".to_string(),
    ))
}

/// The ID to probe after `taken` is found occupied.
///
/// Normally `taken + 1`: allocation starts at `max_edge_id + 1`, so the IDs
/// above it are free. That sequence ends at `u64::MAX`, which any client can
/// claim through `POST /graph/edges`; saturating there pinned every probe on
/// the one taken ID. Past it, the probe jumps to a random ID instead — with far
/// fewer than 2^64 edges stored, a random ID is almost never taken.
fn next_edge_candidate(taken: u64) -> u64 {
    taken.checked_add(1).unwrap_or_else(random_edge_id)
}

/// A random edge ID, from std's randomly keyed SipHash: every `RandomState`
/// gets distinct keys (seeded randomly per thread, then advanced per
/// instance). Good enough to avoid collisions; not meant for cryptography.
fn random_edge_id() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(0_u8)
}

/// Remove a relation edge by ID.
#[utoipa::path(
    delete,
    path = "/collections/{name}/relations/{edge_id}",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("edge_id" = String, Path, description = "Edge ID to remove (u64 as a string; precision-safe above 2^53-1)", pattern = "^[0-9]+$")
    ),
    responses(
        (status = 204, description = "Relation removed"),
        (status = 404, description = "Collection or edge not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse)
    ),
    tag = "graph"
)]
pub async fn unrelate_points(
    Path((name, edge_id)): Path<(String, u64)>,
    State(state): State<Arc<AppState>>,
) -> axum::response::Response {
    let coll = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(r) => return r,
    };

    // Edge removal takes write locks and persists — run it on the blocking pool.
    match run_blocking(move || coll.try_remove_edge(edge_id)).await {
        Ok(removed) => edge_removal_answer(removed, edge_id, &name).into_response(),
        Err(resp) => resp,
    }
}

/// List outgoing relation edges for a point.
#[utoipa::path(
    get,
    path = "/collections/{name}/points/{id}/relations",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("id" = String, Path, description = "Point ID (u64 as a string; precision-safe above 2^53-1)", pattern = "^[0-9]+$")
    ),
    responses(
        (status = 200, description = "Outgoing relations", body = RelationsResponse),
        (status = 400, description = "A scope narrowing relation reads cannot apply (VELES-009), or a read the access gate denied with a client error (its own code)", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 500, description = "An engine fault, or a read the access gate denied with an engine error (its own code)", body = ErrorResponse)
    ),
    tag = "graph"
)]
pub async fn get_point_relations(
    Path((name, id)): Path<(String, u64)>,
    State(state): State<Arc<AppState>>,
) -> axum::response::Response {
    let coll = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(r) => return r,
    };

    // The read gate and the edge listing (edge-store shard locks) run on the
    // blocking pool. Edges carry no payload a scope could filter, so a scope
    // refuses the read, as on every other graph read.
    let gate_state = Arc::clone(&state);
    let listed = run_blocking(move || {
        authorize_unscoped_read(
            &gate_state,
            &name,
            QueryOperationKind::GraphTraversal,
            "relation reads",
        )
        .map(|()| coll.get_outgoing_edges(id))
    })
    .await;
    let raw_edges = match listed {
        Ok(Ok(edges)) => edges,
        Ok(Err(refusal)) => return auto_core_error_response(&refusal),
        Err(resp) => return resp,
    };
    let edges: Vec<RelationEdge> = raw_edges
        .into_iter()
        .map(|e| RelationEdge {
            id: e.id(),
            source: e.source(),
            target: e.target(),
            rel_type: e.label().to_string(),
            properties: serde_json::to_value(e.properties()).unwrap_or_default(),
        })
        .collect();

    let count = edges.len();
    Json(RelationsResponse { edges, count }).into_response()
}

/// Set (or refresh) the durable TTL of a point.
///
/// Persists `_veles_expires_at` in the point's payload so the expiry
/// survives a restart. A `ttl_seconds` of `0` expires the point immediately.
/// Expired points are excluded from all read surfaces (search/get/scroll/query);
/// refreshing an expired point returns 404; storage is reclaimed lazily.
#[utoipa::path(
    patch,
    path = "/collections/{name}/points/{id}/ttl",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("id" = String, Path, description = "Point ID (u64 as a string; precision-safe above 2^53-1)", pattern = "^[0-9]+$")
    ),
    request_body = SetTtlRequest,
    responses(
        (status = 204, description = "TTL set successfully"),
        (status = 400, description = "Non-object payload", body = ErrorResponse),
        (status = 404, description = "Collection or point not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    ),
    tag = "points"
)]
pub async fn set_point_ttl(
    Path((name, id)): Path<(String, u64)>,
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetTtlRequest>,
) -> axum::response::Response {
    let coll = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(r) => return r,
    };

    // The read-modify-write (get + write back with fsync) is synchronous core
    // code — run it on the blocking pool.
    run_blocking(move || set_point_ttl_sync(&coll, id, req.ttl_seconds, &name))
        .await
        .unwrap_or_else(|resp| resp)
}

/// Synchronous body of [`set_point_ttl`]: reads the point, stamps the durable
/// expiry, and writes it back. Runs on the blocking pool.
fn set_point_ttl_sync(
    coll: &velesdb_core::AnyCollection,
    id: u64,
    ttl_seconds: u64,
    name: &str,
) -> axum::response::Response {
    // Written back below: a payload that cannot be read is no empty one.
    let read = coll.try_get(&[id]);
    let point = match read.map(|rows| rows.into_iter().flatten().next()) {
        Ok(Some(p)) => p,
        Err(e) => return auto_core_error_response(&e),
        Ok(None) => {
            let err = velesdb_core::Error::PointNotFound(id);
            return (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    error: format!("{err} in collection '{name}'"),
                    code: Some(err.code().to_string()),
                }),
            )
                .into_response();
        }
    };

    let expires_at = now_secs().saturating_add(ttl_seconds);
    let updated = match stamp_ttl(point, id, expires_at, name) {
        Ok(p) => p,
        Err(r) => return r,
    };

    // The point was read, and a read returns no sparse vectors: written
    // back, it keeps the ones it stores, where an upsert would drop them.
    match coll.write_back(vec![updated]) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => auto_core_error_response(&e),
    }
}

/// Injects `_veles_expires_at` into a point's payload and returns an updated
/// [`Point`] ready for upsert. Returns an error response when the payload is
/// not a JSON object.
// axum::response::Response is intentionally large; this is the standard handler error type.
#[allow(clippy::result_large_err)]
fn stamp_ttl(
    point: Point,
    id: u64,
    expires_at: u64,
    collection: &str,
) -> Result<Point, axum::response::Response> {
    let mut payload = point
        .payload
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));

    let Some(obj) = payload.as_object_mut() else {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            format!("point {id} in '{collection}' has a non-object payload"),
        ));
    };

    obj.insert(
        EXPIRES_AT_KEY.to_string(),
        serde_json::Value::from(expires_at),
    );

    Ok(Point {
        id,
        vector: point.vector,
        payload: Some(payload),
        sparse_vectors: point.sparse_vectors,
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
#[path = "relations_tests.rs"]
mod tests;
