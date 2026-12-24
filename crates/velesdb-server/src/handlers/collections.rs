//! Collection management handlers.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::sync::Arc;

use crate::types::{CollectionResponse, CreateCollectionRequest, ErrorResponse};
use crate::AppState;
use velesdb_core::HnswOverrides;
use velesdb_core::{DistanceMetric, StorageMode};

use super::helpers::{
    authorize_unscoped_read, auto_core_error_response, error_response, get_collection_or_404,
    run_blocking, worker_failure,
};

/// List all collections.
#[utoipa::path(
    get,
    path = "/collections",
    tag = "collections",
    responses(
        (status = 200, description = "List of collections", body = Object)
    )
)]
pub async fn list_collections(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let collections = state.db.list_collections();
    Json(serde_json::json!({ "collections": collections }))
}

/// Create a new collection.
#[utoipa::path(
    post,
    path = "/collections",
    tag = "collections",
    request_body = CreateCollectionRequest,
    responses(
        (status = 201, description = "Collection created, whole — built in a staging directory of the data directory, then renamed onto its name", body = Object),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 409, description = "A collection of that name exists (`VELES-001`), another caller deleted it before its options were stored (`VELES-040`), or the name's directory holds a collection that could not be opened (`VELES-039`): the message says why, and that the open retried for the create may have cut a torn WAL tail or moved a sparse index that does not decode aside. DELETE the collection to move its directory aside and free the name. Also when the name's directory is no collection — no `config.json` — which the database leaves as it is (`VELES-039`; the message names the directory). Also while a handle kept on a deleted collection of that name has its files open, which Windows then does not remove (`VELES-039`): create again once it is dropped", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn create_collection(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateCollectionRequest>,
) -> impl IntoResponse {
    let metric = match parse_distance_metric(&req.metric) {
        Ok(m) => m,
        Err(resp) => return resp,
    };

    let storage_mode = match parse_storage_mode(&req.storage_mode) {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    // Collection creation is synchronous core code (registry locks + disk
    // I/O + fsync) — run it on the blocking pool.
    let state_clone = Arc::clone(&state);
    run_blocking(
        move || match dispatch_create(&state_clone, &req, metric, storage_mode) {
            Ok(Ok(())) => create_collection_success_response(&req),
            Ok(Err(e)) => auto_core_error_response(&e),
            Err(resp) => resp,
        },
    )
    .await
    .unwrap_or_else(|resp| resp)
}

/// Parse a distance metric string into the core enum.
///
/// Delegates to [`DistanceMetric::from_str`] to keep alias parsing in one place.
#[allow(clippy::result_large_err)]
fn parse_distance_metric(raw: &str) -> Result<DistanceMetric, axum::response::Response> {
    raw.parse::<DistanceMetric>()
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, e.to_string()))
}

/// Parse a storage mode string into the core enum.
///
/// Delegates to [`StorageMode::from_str`] (single source of truth in `velesdb-core`).
#[allow(clippy::result_large_err)]
fn parse_storage_mode(raw: &str) -> Result<StorageMode, axum::response::Response> {
    raw.parse::<StorageMode>()
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, e))
}

/// The HNSW parameters the request pins; core resolves the rest
/// (`[hnsw]`, then the auto-tuning for the collection's dimension).
const fn hnsw_overrides(req: &CreateCollectionRequest) -> HnswOverrides {
    HnswOverrides {
        m: req.hnsw_m,
        ef_construction: req.hnsw_ef_construction,
        max_elements: req.hnsw_max_elements,
        alpha: req.hnsw_alpha,
    }
}

/// Create a vector collection, requiring a dimension in the request.
///
/// Applies advanced configuration overrides (pq_rescore_oversampling,
/// deferred_indexing, async_index_builder) in a second pass via
/// `VectorCollection::apply_advanced_config` once the base collection
/// has been registered. This two-step approach keeps the core
/// `Database::create_vector_collection_*` API stable while still
/// honouring the full PROP-CONFIG-ADVANCED field set on the REST
/// surface. All three take effect at once: the collection is new, so it
/// runs no deferred indexer or async index builder that the second step
/// would have to replace (`VectorCollection::pending_reopen` stays empty).
#[allow(clippy::result_large_err)]
fn create_vector_collection(
    state: &AppState,
    req: &CreateCollectionRequest,
    metric: DistanceMetric,
    storage_mode: StorageMode,
) -> Result<velesdb_core::error::Result<()>, axum::response::Response> {
    let dimension = req.dimension.ok_or_else(|| {
        error_response(
            StatusCode::BAD_REQUEST,
            "dimension is required for vector collections".to_string(),
        )
    })?;

    // Parse the advanced override fields up-front so a malformed JSON
    // payload fails the request before any collection is created on
    // disk. This avoids the half-initialised state where the base
    // collection exists but the advanced fields are missing.
    let advanced = parse_advanced_config(req)?;

    // Phase 1: create the base collection. Core resolves every HNSW field
    // the request leaves unset and refuses an out-of-range one (e.g.
    // `hnsw_alpha < 1.0`) before anything is created on disk.
    let base_result = state.db.create_vector_collection_with_overrides(
        &req.name,
        dimension,
        metric,
        storage_mode,
        hnsw_overrides(req),
        None,
    );
    if let Err(e) = base_result {
        return Ok(Err(e));
    }

    // Phase 2: persist advanced overrides if any were requested.
    if advanced.has_any() {
        return Ok(apply_advanced_with_rollback(state, &req.name, advanced));
    }

    Ok(Ok(()))
}

/// Applies advanced config overrides with rollback on failure.
///
/// If `apply_advanced_config` fails, deletes the collection to avoid
/// orphaned half-initialised state, and logs diagnostics for operators.
fn apply_advanced_with_rollback(
    state: &AppState,
    name: &str,
    advanced: AdvancedCreateOverrides,
) -> velesdb_core::error::Result<()> {
    let Some(coll) = state.db.get_vector_collection(name) else {
        return Err(velesdb_core::error::Error::CollectionNotFound(
            name.to_string(),
        ));
    };
    if let Err(phase_two_err) = coll.apply_advanced_config(
        advanced.pq_rescore_oversampling,
        advanced.deferred_indexing,
        advanced.async_index_builder,
    ) {
        drop(coll);
        let rollback_outcome = state.db.delete_collection(name);
        if let Err(ref rollback_err) = rollback_outcome {
            tracing::warn!(
                collection = %name,
                rollback_error = %rollback_err,
                phase_two_error = %phase_two_err,
                "failed to roll back collection after apply_advanced_config error"
            );
        }
        log_rollback_invariant(state, name, &rollback_outcome, &phase_two_err);
        return Err(phase_two_err);
    }
    Ok(())
}

/// Logs a critical diagnostic if a collection survives rollback.
fn log_rollback_invariant(
    state: &AppState,
    name: &str,
    rollback_outcome: &velesdb_core::error::Result<()>,
    phase_two_err: &velesdb_core::error::Error,
) {
    if state.db.get_any_collection(name).is_some() {
        tracing::error!(
            collection = %name,
            rollback_outcome = ?rollback_outcome,
            phase_two_error = %phase_two_err,
            "post-rollback invariant violated: collection still present in \
             registry after delete_collection was attempted. Manual \
             reconciliation required — client retries will fail with \
             CollectionExists until the orphaned collection is cleaned up."
        );
    }
}

/// Parsed advanced override fields for the create-collection pipeline.
///
/// The outer `Option` signals whether the field was present in the
/// request body; the inner `Option` carries the value the caller
/// wanted to persist (including explicit `null` → `Some(None)`).
/// A local clippy allow is applied because the three-state semantics
/// are the intended contract here.
#[allow(clippy::option_option)]
#[derive(Default)]
struct AdvancedCreateOverrides {
    pq_rescore_oversampling: Option<Option<u32>>,
    deferred_indexing: Option<Option<velesdb_core::collection::streaming::DeferredIndexerConfig>>,
    async_index_builder:
        Option<Option<velesdb_core::collection::streaming::AsyncIndexBuilderConfig>>,
}

impl AdvancedCreateOverrides {
    fn has_any(&self) -> bool {
        self.pq_rescore_oversampling.is_some()
            || self.deferred_indexing.is_some()
            || self.async_index_builder.is_some()
    }
}

/// Parses the advanced override JSON fields on `CreateCollectionRequest`
/// into typed `CollectionConfig` fragments. A malformed JSON payload
/// becomes a 400 response.
#[allow(clippy::result_large_err)]
fn parse_advanced_config(
    req: &CreateCollectionRequest,
) -> Result<AdvancedCreateOverrides, axum::response::Response> {
    let mut overrides = AdvancedCreateOverrides {
        pq_rescore_oversampling: req.pq_rescore_oversampling.map(Some),
        ..Default::default()
    };

    if let Some(ref value) = req.deferred_indexing {
        let parsed: velesdb_core::collection::streaming::DeferredIndexerConfig =
            serde_json::from_value(value.clone()).map_err(|e| {
                error_response(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid 'deferred_indexing' configuration: {e}"),
                )
            })?;
        overrides.deferred_indexing = Some(Some(parsed));
    }

    if let Some(ref value) = req.async_index_builder {
        let parsed: velesdb_core::collection::streaming::AsyncIndexBuilderConfig =
            serde_json::from_value(value.clone()).map_err(|e| {
                error_response(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid 'async_index_builder' configuration: {e}"),
                )
            })?;
        overrides.async_index_builder = Some(Some(parsed));
    }

    Ok(overrides)
}

/// Parses the optional `graph_schema` JSON field on
/// `CreateCollectionRequest` into a typed `GraphSchema`. When the field
/// is absent the schemaless default is returned, preserving backward
/// compatibility with callers that relied on the previous behaviour.
#[allow(clippy::result_large_err)]
fn parse_graph_schema(
    req: &CreateCollectionRequest,
) -> Result<velesdb_core::GraphSchema, axum::response::Response> {
    match req.graph_schema.as_ref() {
        Some(value) => serde_json::from_value(value.clone()).map_err(|e| {
            error_response(
                StatusCode::BAD_REQUEST,
                format!("Invalid 'graph_schema' payload: {e}"),
            )
        }),
        None => Ok(velesdb_core::GraphSchema::schemaless()),
    }
}

/// Dispatch collection creation based on `collection_type`.
#[allow(clippy::result_large_err)]
fn dispatch_create(
    state: &AppState,
    req: &CreateCollectionRequest,
    metric: DistanceMetric,
    storage_mode: StorageMode,
) -> Result<velesdb_core::error::Result<()>, axum::response::Response> {
    match req.collection_type.to_lowercase().as_str() {
        "metadata_only" | "metadata-only" | "metadata" => {
            Ok(state.db.create_metadata_collection(&req.name))
        }
        "graph" | "knowledge_graph" | "kg" => {
            let schema = parse_graph_schema(req)?;
            // `dimension` gives the nodes embeddings, indexed and searched
            // with `metric`; without it the graph has none, and `metric`
            // has nothing to apply to.
            Ok(match req.dimension {
                Some(dimension) => state
                    .db
                    .create_graph_collection_with_embeddings(&req.name, schema, dimension, metric),
                None => state.db.create_graph_collection(&req.name, schema),
            })
        }
        "vector" | "" => create_vector_collection(state, req, metric, storage_mode),
        _ => Err(error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid collection_type: {}. Valid: vector, graph, metadata_only",
                req.collection_type
            ),
        )),
    }
}

/// Build a 201 Created response for successful collection creation.
fn create_collection_success_response(req: &CreateCollectionRequest) -> axum::response::Response {
    let mut warnings = Vec::new();
    let is_vector = matches!(req.collection_type.to_lowercase().as_str(), "vector" | "");
    if is_vector {
        warnings.push("Collection dimension and metric are immutable after creation. If your embedding model changes, create a new collection and reindex data.");
        warnings.push("For first queries, start without strict filters/thresholds, then tighten progressively.");
    }

    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "message": "Collection created",
            "name": req.name,
            "type": req.collection_type,
            "warnings": warnings
        })),
    )
        .into_response()
}

/// Get collection information.
#[utoipa::path(
    get,
    path = "/collections/{name}",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection details", body = CollectionResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse)
    )
)]
pub async fn get_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    if let Err(refusal) = authorize_unscoped_read(
        &state,
        &name,
        velesdb_core::observer::QueryOperationKind::Select,
        "collection metadata reads",
    ) {
        return auto_core_error_response(&refusal);
    }

    let config = collection.config();
    Json(CollectionResponse {
        name: config.name,
        dimension: config.dimension,
        metric: format!("{:?}", config.metric).to_lowercase(),
        point_count: config.point_count,
        storage_mode: format!("{:?}", config.storage_mode).to_lowercase(),
    })
    .into_response()
}

/// Run a quick sanity check for onboarding and troubleshooting.
#[utoipa::path(
    get,
    path = "/collections/{name}/sanity",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection sanity status", body = Object),
        (status = 404, description = "Collection not found", body = ErrorResponse)
    )
)]
pub async fn collection_sanity(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    if let Err(refusal) = authorize_unscoped_read(
        &state,
        &name,
        velesdb_core::observer::QueryOperationKind::Select,
        "collection metadata reads",
    ) {
        return auto_core_error_response(&refusal);
    }

    let config = collection.config();
    build_sanity_response(&state, &config, &collection)
}

/// Build the JSON sanity check response body. `point_count` is the
/// collection's size (a graph's nodes, with an embedding or not); the
/// checks are core's diagnostics ([`velesdb_core::AnyCollection::diagnostics`]),
/// the very fields `/diagnostics` reports, so the two endpoints agree — a
/// metadata collection with rows has data but is not search-ready. The
/// hints follow search readiness.
fn build_sanity_response(
    state: &AppState,
    config: &velesdb_core::collection::CollectionConfig,
    collection: &velesdb_core::AnyCollection,
) -> axum::response::Response {
    let diagnostics = collection.diagnostics();
    Json(serde_json::json!({
        "collection": config.name,
        "dimension": config.dimension,
        "metric": format!("{:?}", config.metric).to_lowercase(),
        "point_count": config.point_count,
        "is_empty": collection.is_empty(),
        "checks": {
            "has_vectors": diagnostics.has_vectors,
            "search_ready": diagnostics.search_ready,
            "dimension_configured": diagnostics.dimension_configured
        },
        "diagnostics": {
            "search_requests_total": state.onboarding_metrics.search_requests_total.load(std::sync::atomic::Ordering::Relaxed),
            "dimension_mismatch_total": state.onboarding_metrics.dimension_mismatch_total.load(std::sync::atomic::Ordering::Relaxed),
            "empty_search_results_total": state.onboarding_metrics.empty_search_results_total.load(std::sync::atomic::Ordering::Relaxed),
            "filter_parse_errors_total": state.onboarding_metrics.filter_parse_errors_total.load(std::sync::atomic::Ordering::Relaxed)
        },
        "hints": sanity_hints(&diagnostics)
    }))
    .into_response()
}

/// What `/sanity` suggests next, from the collection's search readiness: a
/// search-ready one is searched, a collection without a vector dimension
/// (metadata-only, or a graph without embeddings) is queried with VelesQL,
/// and one with a dimension but no vector yet needs vectors first.
fn sanity_hints(
    diagnostics: &velesdb_core::collection::CollectionDiagnostics,
) -> Vec<&'static str> {
    if diagnostics.search_ready {
        vec!["Run a search without strict filters first, then tighten filters progressively."]
    } else if !diagnostics.dimension_configured {
        vec![
            "This collection has no vector dimension: query it with VelesQL instead of a vector search.",
            "Verify you are querying the intended collection.",
        ]
    } else {
        vec![
            "Insert at least one known vector before evaluating search quality.",
            "Verify you are querying the intended collection.",
        ]
    }
}

/// Delete a collection.
#[utoipa::path(
    delete,
    path = "/collections/{name}",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection deleted. A collection on disk that could not be opened is dropped too: its directory is moved aside whole, to `<name>.unreadable-<unix milliseconds>` in the data directory, and the name is free", body = Object),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection could not be opened and its directory is a link, which the database does not rename (`VELES-039`); nothing was moved or deleted but what the open retried for the delete may have done. Also when the name's directory is no collection — no `config.json` — which the database leaves as it is (`VELES-039`; the message names the directory)", body = ErrorResponse),
        (status = 500, description = "The collection's directory could not be moved aside; the collection is as it was, and writable", body = ErrorResponse)
    )
)]
pub async fn delete_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    // Collection deletion is synchronous core code (registry locks + disk
    // I/O) — run it on the blocking pool.
    let state_clone = Arc::clone(&state);
    let coll_name = name.clone();
    match run_blocking(move || state_clone.db.delete_collection(&coll_name)).await {
        Ok(Ok(())) => Json(serde_json::json!({
            "message": "Collection deleted",
            "name": name
        }))
        .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(resp) => resp,
    }
}

/// Check if a collection is empty.
#[utoipa::path(
    get,
    path = "/collections/{name}/empty",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Empty status", body = Object),
        (status = 404, description = "Collection not found", body = ErrorResponse)
    )
)]
pub async fn is_empty(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    if let Err(refusal) = authorize_unscoped_read(
        &state,
        &name,
        velesdb_core::observer::QueryOperationKind::Select,
        "collection metadata reads",
    ) {
        return auto_core_error_response(&refusal);
    }

    Json(serde_json::json!({
        "is_empty": collection.is_empty()
    }))
    .into_response()
}

/// Flush pending changes to disk.
#[utoipa::path(
    post,
    path = "/collections/{name}/flush",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Flushed successfully", body = Object),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Flush failed", body = ErrorResponse)
    )
)]
pub async fn flush_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match get_collection_or_404(&state, &name) {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let result = tokio::task::spawn_blocking(move || collection.flush()).await;
    match result {
        Ok(Ok(())) => Json(serde_json::json!({
            "message": "Flushed successfully",
            "collection": name
        }))
        .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("flush", &join_err)),
    }
}
