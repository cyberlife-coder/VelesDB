//! Index management handlers (EPIC-009 Propagation).

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::sync::Arc;

use crate::types::{CreateIndexRequest, ErrorResponse, IndexResponse, ListIndexesResponse};
use crate::AppState;
use velesdb_core::WriteOperation;

use super::helpers::{
    authorize_unscoped_read, auto_core_error_response, error_response,
    get_vector_collection_or_404, run_blocking, vector_collection_to_write,
};

/// Create a property index on a vector collection.
///
/// Only a vector collection carries these indexes. For a graph or a
/// metadata-only collection the index endpoints answer `404`, as they do for
/// a name that does not exist.
#[utoipa::path(
    post,
    path = "/collections/{name}/indexes",
    tag = "indexes",
    request_body = CreateIndexRequest,
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 201, description = "Index created", body = IndexResponse),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found, or not a vector collection", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn create_index(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<CreateIndexRequest>,
) -> impl IntoResponse {
    let collection =
        match vector_collection_to_write(&state, &name, WriteOperation::CREATE_INDEX).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    // Index creation scans the collection under write locks — run it on
    // the blocking pool.
    run_blocking(move || create_index_sync(&collection, req))
        .await
        .unwrap_or_else(|resp| resp)
}

/// Synchronous body of [`create_index`]: dispatches the index build and
/// reads back the created index's stats. Runs on the blocking pool.
fn create_index_sync(
    collection: &velesdb_core::collection::VectorCollection,
    req: CreateIndexRequest,
) -> axum::response::Response {
    let result = match dispatch_index_creation(collection, &req) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    match result {
        Ok(()) => {
            // Retrieve real cardinality/memory_bytes from the freshly-created index.
            let (cardinality, memory_bytes) = collection
                .list_indexes()
                .into_iter()
                .find(|i| i.label == req.label && i.property == req.property)
                .map_or((0, 0), |i| (i.cardinality, i.memory_bytes));

            (
                StatusCode::CREATED,
                Json(IndexResponse {
                    label: req.label,
                    property: req.property,
                    index_type: req.index_type,
                    cardinality,
                    memory_bytes,
                }),
            )
                .into_response()
        }
        Err(e) => auto_core_error_response(&e),
    }
}

/// Dispatch index creation by type.
#[allow(clippy::result_large_err)]
fn dispatch_index_creation(
    collection: &velesdb_core::collection::VectorCollection,
    req: &CreateIndexRequest,
) -> Result<velesdb_core::error::Result<()>, axum::response::Response> {
    match req.index_type.to_lowercase().as_str() {
        "hash" => Ok(collection.create_property_index(&req.label, &req.property)),
        "range" => Ok(collection.create_range_index(&req.label, &req.property)),
        _ => Err(error_response(
            StatusCode::BAD_REQUEST,
            format!("Invalid index_type: {}. Valid: hash, range", req.index_type),
        )),
    }
}

/// List all indexes on a vector collection.
///
/// Only a vector collection carries these indexes. For a graph or a
/// metadata-only collection the index endpoints answer `404`, as they do for
/// a name that does not exist.
#[utoipa::path(
    get,
    path = "/collections/{name}/indexes",
    tag = "indexes",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "List of indexes", body = ListIndexesResponse),
        (status = 404, description = "Collection not found, or not a vector collection", body = ErrorResponse)
    )
)]
pub async fn list_indexes(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let operation = velesdb_core::observer::QueryOperationKind::Select;
    let what = "collection metadata reads";
    if let Err(refusal) = authorize_unscoped_read(&state, &name, operation, what).await {
        return auto_core_error_response(&refusal);
    }
    let collection = match get_vector_collection_or_404(&state, &name).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    // Index metadata reads take the index registry lock, which long index
    // builds hold — run it on the blocking pool.
    let core_indexes = match run_blocking(move || collection.list_indexes()).await {
        Ok(indexes) => indexes,
        Err(resp) => return resp,
    };
    let indexes: Vec<IndexResponse> = core_indexes.into_iter().map(index_response).collect();
    let total = indexes.len();

    Json(ListIndexesResponse { indexes, total }).into_response()
}

fn index_response(index: velesdb_core::IndexInfo) -> IndexResponse {
    IndexResponse {
        label: index.label,
        property: index.property,
        index_type: index.index_type,
        cardinality: index.cardinality,
        memory_bytes: index.memory_bytes,
    }
}

/// Delete a property index of a vector collection.
///
/// Only a vector collection carries these indexes. For a graph or a
/// metadata-only collection the index endpoints answer `404`, as they do for
/// a name that does not exist.
#[utoipa::path(
    delete,
    path = "/collections/{name}/indexes/{label}/{property}",
    tag = "indexes",
    params(
        ("name" = String, Path, description = "Collection name"),
        ("label" = String, Path, description = "Node label"),
        ("property" = String, Path, description = "Property name")
    ),
    responses(
        (status = 200, description = "Index deleted", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Index or collection not found, or the collection is not a vector collection", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse)
    )
)]
pub async fn delete_index(
    State(state): State<Arc<AppState>>,
    Path((name, label, property)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let collection =
        match vector_collection_to_write(&state, &name, WriteOperation::DROP_INDEX).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    // Index removal takes the index registry write lock and persists — run
    // it on the blocking pool.
    let dropped_label = label.clone();
    let dropped_property = property.clone();
    let result =
        run_blocking(move || collection.drop_index(&dropped_label, &dropped_property)).await;
    match result {
        Ok(Ok(true)) => Json(serde_json::json!({
            "message": "Index deleted",
            "label": label,
            "property": property
        }))
        .into_response(),
        Ok(Ok(false)) => error_response(
            StatusCode::NOT_FOUND,
            format!("Index on {label}.{property} not found"),
        ),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(resp) => resp,
    }
}
