//! Point operations handlers.

mod ndjson_lines;
pub mod raw;
pub mod relations;
pub mod streaming;

pub use ndjson_lines::NdjsonLineLimit;

pub use raw::upsert_points_raw;
pub use relations::{get_point_relations, relate_points, set_point_ttl, unrelate_points};
pub use streaming::{
    __path_enable_streaming, __path_stream_insert, __path_stream_upsert_points, enable_streaming,
    stream_insert, stream_upsert_points,
};

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::sync::Arc;

use crate::types::{
    ErrorResponse, ScrollPoint, ScrollRequest, ScrollResponse, SparseVectorInput,
    UpsertPointsRequest,
};
use crate::AppState;
use velesdb_core::api_types::serde_id;
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::{Point, WriteOperation};

use crate::handlers::helpers::{
    admit_read, and_scope, auto_core_error_response, error_response, get_vector_collection_or_404,
    run_blocking, vector_collection_to_delete_from, vector_collection_to_write, worker_failure,
};

use velesdb_core::index::sparse::SparseVector;

/// Converts sparse vector input fields from a request into a `BTreeMap<String, SparseVector>`.
///
/// Merges `sparse_vector` (single, stored under `""`) and `sparse_vectors` (named map).
/// Named map takes precedence if both provide the same key.
fn convert_sparse_inputs(
    sparse_vector: Option<SparseVectorInput>,
    sparse_vectors: Option<std::collections::BTreeMap<String, SparseVectorInput>>,
) -> Result<Option<std::collections::BTreeMap<String, SparseVector>>, String> {
    let has_single = sparse_vector.is_some();
    let has_named = sparse_vectors.as_ref().is_some_and(|m| !m.is_empty());

    if !has_single && !has_named {
        return Ok(None);
    }

    let mut result = std::collections::BTreeMap::new();

    // Single sparse vector goes under default name ""
    if let Some(sv_input) = sparse_vector {
        let sv = sv_input.into_sparse_vector()?;
        result.insert(String::new(), sv);
    }

    // Named sparse vectors (overwrite default if same key).
    if let Some(named) = sparse_vectors {
        merge_named_sparse_vectors(named, &mut result)?;
    }

    Ok(Some(result))
}

/// Merge a named-sparse-vector map into `result`, converting each input.
///
/// If both `sparse_vector` and `sparse_vectors[""]` are supplied, the named map
/// wins; a debug trace is emitted so operators can spot this (usually
/// unintentional) pattern.
fn merge_named_sparse_vectors(
    named: std::collections::BTreeMap<String, SparseVectorInput>,
    result: &mut std::collections::BTreeMap<String, SparseVector>,
) -> Result<(), String> {
    for (name, sv_input) in named {
        let sv = sv_input
            .into_sparse_vector()
            .map_err(|e| format!("sparse_vectors['{name}']: {e}"))?;
        if name.is_empty() && result.contains_key("") {
            tracing::debug!(
                "sparse_vector (default \"\") is being overwritten by \
                 sparse_vectors[\"\"] — supply only one to avoid ambiguity"
            );
        }
        result.insert(name, sv);
    }
    Ok(())
}

/// Maximum number of points in a single JSON upsert request.
///
/// Consistent with `MAX_BULK_DELETE_SIZE`.
/// The 100 MB body limit on the route already bounds bytes; this constant
/// bounds the point *count* to prevent memory amplification from metadata-only
/// or tiny-vector collections where 100 MB of JSON can represent millions of points.
const MAX_UPSERT_BATCH_SIZE: usize = 100_000;

/// Upsert points to a collection.
#[utoipa::path(
    post,
    path = "/collections/{name}/points",
    tag = "points",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = UpsertPointsRequest,
    responses(
        (status = 200, description = "Points upserted", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 400, description = "Invalid request or batch too large", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn upsert_points(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<UpsertPointsRequest>,
) -> impl IntoResponse {
    let collection = match vector_collection_to_write(&state, &name, WriteOperation::UPSERT).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    if req.points.len() > MAX_UPSERT_BATCH_SIZE {
        return error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "Batch too large: {} points (max {MAX_UPSERT_BATCH_SIZE})",
                req.points.len()
            ),
        );
    }

    let points = match build_points_from_request(req) {
        Ok(p) => p,
        Err(e) => {
            return error_response(StatusCode::BAD_REQUEST, e);
        }
    };

    // CRITICAL: upsert_bulk is blocking (HNSW insertion + I/O).
    // Must use spawn_blocking to avoid blocking the async runtime.
    let result = tokio::task::spawn_blocking(move || collection.upsert_bulk(&points)).await;

    upsert_result_to_response(result)
}

/// Convert a `spawn_blocking` bulk-upsert result into an HTTP response.
///
/// On success it returns `{message, count}` (core has already reported the
/// write to the observer); a core error maps via [`auto_core_error_response`]
/// and a task panic yields a 500.
/// Shared by [`upsert_points`] and [`raw::upsert_points_raw`].
pub(super) fn upsert_result_to_response(
    result: Result<velesdb_core::Result<usize>, tokio::task::JoinError>,
) -> axum::response::Response {
    match result {
        Ok(Ok(inserted)) => Json(serde_json::json!({
            "message": "Points upserted",
            "count": inserted
        }))
        .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(e) => auto_core_error_response(&worker_failure("blocking", &e)),
    }
}

/// Convert an `UpsertPointsRequest` into a `Vec<Point>`, merging sparse inputs.
fn build_points_from_request(req: UpsertPointsRequest) -> Result<Vec<Point>, String> {
    req.points
        .into_iter()
        .map(|p| {
            let sparse = convert_sparse_inputs(p.sparse_vector, p.sparse_vectors)?;
            let mut point = Point::new(p.id, p.vector, p.payload);
            point.sparse_vectors = sparse;
            Ok(point)
        })
        .collect()
}

/// Get a point by ID.
#[utoipa::path(
    get,
    path = "/collections/{name}/points/{id}",
    tag = "points",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("id" = String, Path, description = "Point ID (u64 as a string; precision-safe above 2^53-1)", pattern = "^[0-9]+$")
    ),
    responses(
        (status = 200, description = "Point found", body = Object),
        (status = 400, description = "A read the access gate denied with a client error (its own code)", body = ErrorResponse),
        (status = 404, description = "Point or collection not found, or the point is outside the access gate's scope", body = ErrorResponse),
        (status = 500, description = "An engine fault, or a read the access gate denied with an engine error (its own code)", body = ErrorResponse)
    )
)]
pub async fn get_point(
    State(state): State<Arc<AppState>>,
    Path((name, id)): Path<(String, u64)>,
) -> impl IntoResponse {
    let (scope, collection) = match admit_rows_read(&state, &name).await {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    // The lookup takes storage read locks. A scope hides a point outside it,
    // which then reads as not found.
    let read = run_blocking(move || {
        let point = collection.get(&[id]).into_iter().next().flatten();
        point.filter(|p| in_scope(p, scope.as_ref()))
    })
    .await;
    let point = match read {
        Ok(point) => point,
        Err(resp) => return resp,
    };

    match point {
        // ID as a string for JS precision-safety above 2^53-1, consistent with
        // every other read surface (search/scroll/relations, see `serde_id`).
        Some(point) => Json(serde_json::json!({
            "id": point.id.to_string(),
            "vector": point.vector,
            "payload": point.payload
        }))
        .into_response(),
        // PR #586 Devin fix: emit `VELES-003 PointNotFound` via
        // `auto_core_error_response` so typed-error clients surface
        // `PointNotFoundError` instead of a generic fallback.
        None => auto_core_error_response(&velesdb_core::Error::PointNotFound(id)),
    }
}

/// Delete a point by ID.
///
/// Answers like `GET` on the same path: `404 VELES-003` when no point is
/// stored under `id`, so a client can tell "deleted" from "was not there".
/// The delete is still idempotent — nothing changes either way. A point
/// outside the rows the access policy shows the caller was not there.
#[utoipa::path(
    delete,
    path = "/collections/{name}/points/{id}",
    tag = "points",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("id" = String, Path, description = "Point ID (u64 as a string; precision-safe above 2^53-1)", pattern = "^[0-9]+$")
    ),
    responses(
        (status = 200, description = "Point deleted", body = Object),
        (status = 400, description = "The access policy shows the caller only some rows, by a scope that a filter of rows cannot express (`VELES-009`)", body = ErrorResponse),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Point (VELES-003) or collection (VELES-002) not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse)
    )
)]
pub async fn delete_point(
    State(state): State<Arc<AppState>>,
    Path((name, id)): Path<(String, u64)>,
) -> impl IntoResponse {
    let (grant, collection) = match vector_collection_to_delete_from(&state, &name).await {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    // Deletion takes write locks and fsyncs — run it on the blocking pool.
    match run_blocking(move || grant.delete_from(&collection, &[id])).await {
        Ok(Ok(0)) => auto_core_error_response(&velesdb_core::Error::PointNotFound(id)),
        // ID as a string for JS precision-safety (see `serde_id`), consistent
        // with the string ID accepted in the path and returned by reads.
        Ok(Ok(_)) => Json(serde_json::json!({
            "message": "Point deleted",
            "id": id.to_string()
        }))
        .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(resp) => resp,
    }
}

/// Scroll through collection points with cursor-based pagination.
///
/// The page size is core's to bound: a `batch_size` of 0, or one above the
/// database's `search.max_results`, is refused with core's own error
/// (`VELES-027` for the ceiling, naming it and how to raise it). An omitted
/// `batch_size` pages 100 rows, or the ceiling when that is lower.
#[utoipa::path(
    post,
    path = "/collections/{name}/points/scroll",
    tag = "points",
    params(("name" = String, Path, description = "Collection name")),
    request_body = ScrollRequest,
    responses(
        (status = 200, description = "Scroll batch, narrowed to the access gate's scope when it returns one", body = ScrollResponse),
        (status = 400, description = "Invalid request, or a read the access gate denied with a client error (its own code)", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody),
        (status = 500, description = "An engine fault, or a read the access gate denied with an engine error (its own code)", body = ErrorResponse)
    )
)]
pub async fn scroll_points(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<ScrollRequest>,
) -> impl IntoResponse {
    let (scope, collection) = match admit_rows_read(&state, &name).await {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    let filter = match parse_scroll_filter(&req.filter) {
        Ok(f) => f,
        Err(resp) => return resp,
    };

    let batch_size = state.db.config().search.scroll_batch_size(req.page_size());
    let cursor = req.cursor;

    // The scope can only narrow the page. `scroll_batch` reads the storages.
    let effective = and_scope(filter, scope);
    let result = tokio::task::spawn_blocking(move || {
        collection.scroll_batch(cursor, batch_size, effective.as_ref())
    })
    .await;

    match result {
        Ok(Ok(batch)) => build_scroll_response(batch),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(e) => auto_core_error_response(&worker_failure("blocking", &e)),
    }
}

/// The preamble of a route that reads rows by id or by page: the read gate,
/// then the collection, with the scope the rows read must fall in.
async fn admit_rows_read(
    state: &Arc<AppState>,
    name: &str,
) -> Result<
    (
        Option<velesdb_core::Filter>,
        velesdb_core::collection::VectorCollection,
    ),
    axum::response::Response,
> {
    let grant = admit_read(state, name, QueryOperationKind::Select)
        .await
        .map_err(|refusal| auto_core_error_response(&refusal))?;
    let collection = get_vector_collection_or_404(state, name).await?;
    Ok((grant.into_scope(), collection))
}

/// Whether a point falls inside a read scope: always without one, and only
/// when the scope filter accepts the point — its payload (`None` reads as
/// `null`, matching no field condition) and its id (an `id` filter can match
/// a point with no payload).
fn in_scope(point: &Point, scope: Option<&velesdb_core::Filter>) -> bool {
    scope.is_none_or(|filter| filter.matches_point(point.id, point.payload.as_ref()))
}

/// Parse the optional filter JSON into a core `Filter`.
#[allow(clippy::result_large_err)]
fn parse_scroll_filter(
    filter_json: &Option<serde_json::Value>,
) -> Result<Option<velesdb_core::Filter>, axum::response::Response> {
    let Some(ref json) = filter_json else {
        return Ok(None);
    };
    serde_json::from_value::<velesdb_core::Filter>(json.clone())
        .map(Some)
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, format!("Invalid filter: {e}")))
}

/// Convert a core `ScrollBatch` into an HTTP JSON response.
fn build_scroll_response(batch: velesdb_core::ScrollBatch) -> axum::response::Response {
    let points: Vec<ScrollPoint> = batch
        .points
        .into_iter()
        .map(|p| ScrollPoint {
            id: p.id,
            vector: p.vector,
            payload: p.payload,
        })
        .collect();
    Json(ScrollResponse {
        next_cursor: batch.next_cursor,
        points,
    })
    .into_response()
}

/// Maximum number of IDs in a single bulk delete request.
const MAX_BULK_DELETE_SIZE: usize = 10_000;

/// Request body for bulk point deletion.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct BulkDeleteRequest {
    /// List of point IDs to delete.
    #[serde(deserialize_with = "serde_id::deserialize_ids_from_string_or_number")]
    #[cfg_attr(feature = "openapi", schema(schema_with = serde_id::ids_array_schema))]
    pub ids: Vec<u64>,
}

/// Deletes multiple points by ID in a single request.
///
/// Accepts a JSON body with a list of point IDs. All IDs are deleted in one
/// call to core, which is more efficient than individual deletions.
///
/// Returns the number of points the delete removed: an id that held no
/// point is silently skipped (idempotent delete) and not counted, and an id
/// repeated in the batch counts once. So is the id of a point outside the
/// rows the access policy shows the caller: it stays, uncounted.
///
/// # Empty payload semantics
///
/// `{ "ids": [] }` on a vector collection is a successful no-op: the
/// response is `200 OK` with `deleted_count = 0`. The collection is looked
/// up first, so an empty batch gets the `404` a non-empty one gets — for a
/// missing collection, and for a graph or metadata-only one, which this
/// endpoint does not serve. This matches Kubernetes-style idempotent batch
/// APIs and lets callers send empty batches without special-casing on the
/// client side.
///
/// # Limits
///
/// Batches larger than `MAX_BULK_DELETE_SIZE` (10000) are rejected with
/// `400 BAD_REQUEST`.
#[utoipa::path(
    post,
    path = "/collections/{name}/points/delete",
    tag = "points",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = BulkDeleteRequest,
    responses(
        (status = 200, description = "Points deleted", body = Object),
        (status = 400, description = "Batch too large. The access policy shows the caller only some rows, by a scope that a filter of rows cannot express (`VELES-009`)", body = ErrorResponse),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Delete failed", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn bulk_delete_points(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<BulkDeleteRequest>,
) -> impl IntoResponse {
    let (grant, collection) = match vector_collection_to_delete_from(&state, &name).await {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    if req.ids.len() > MAX_BULK_DELETE_SIZE {
        return error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "Batch too large: {} IDs (max {MAX_BULK_DELETE_SIZE})",
                req.ids.len()
            ),
        );
    }

    if req.ids.is_empty() {
        return Json(serde_json::json!({
            "message": "No points to delete",
            "collection": name,
            "deleted_count": 0
        }))
        .into_response();
    }

    let ids = req.ids;
    let coll_name = name.clone();

    let result = tokio::task::spawn_blocking(move || grant.delete_from(&collection, &ids)).await;
    match result {
        Ok(Ok(count)) => Json(serde_json::json!({
            "message": "Points deleted",
            "collection": coll_name,
            "deleted_count": count
        }))
        .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("bulk_delete", &join_err)),
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
