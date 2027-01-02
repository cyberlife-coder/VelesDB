//! Admin and diagnostic handlers: stats, config, guardrails, analyze.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::sync::Arc;

use crate::types::{
    CollectionConfigResponse, CollectionDiagnosticsResponse, CollectionStatsResponse,
    ColumnStatsResponse, ErrorResponse, GuardRailsConfigRequest, GuardRailsConfigResponse,
    IndexStatsResponse,
};
use crate::AppState;
use velesdb_core::WriteOperation;

use super::helpers::{
    authorize_unscoped_read, auto_core_error_response, error_response, get_collection_or_404,
    run_blocking, vector_collection_to_write, worker_failure,
};

/// Get detailed collection configuration (HNSW params, storage mode, schema, etc.).
#[utoipa::path(
    get,
    path = "/collections/{name}/config",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection configuration", body = CollectionConfigResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse)
    )
)]
pub async fn get_collection_config(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    if let Err(refusal) = authorize_unscoped_read(
        &state,
        &name,
        velesdb_core::observer::QueryOperationKind::Select,
        "collection metadata reads",
    )
    .await
    {
        return auto_core_error_response(&refusal);
    }
    let collection = match get_collection_or_404(&state, &name).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let config = collection.config();
    let graph_schema = config
        .graph_schema
        .as_ref()
        .and_then(|gs| serde_json::to_value(gs).ok());
    let hnsw_params = config
        .hnsw_params
        .as_ref()
        .and_then(|p| serde_json::to_value(p).ok());

    // `deferred_indexing` is only populated under the `persistence`
    // feature because the core config field is gated the same way.
    #[cfg(feature = "persistence")]
    let deferred_indexing = config
        .deferred_indexing
        .as_ref()
        .and_then(|d| serde_json::to_value(d).ok());
    #[cfg(not(feature = "persistence"))]
    let deferred_indexing = None;

    let async_index_builder = config
        .async_index_builder
        .as_ref()
        .and_then(|a| serde_json::to_value(a).ok());

    Json(CollectionConfigResponse {
        name: config.name,
        dimension: config.dimension,
        metric: format!("{:?}", config.metric).to_lowercase(),
        storage_mode: format!("{:?}", config.storage_mode).to_lowercase(),
        point_count: config.point_count,
        metadata_only: config.metadata_only,
        graph_schema,
        embedding_dimension: config.embedding_dimension,
        schema_version: config.schema_version,
        pq_rescore_oversampling: config.pq_rescore_oversampling,
        hnsw_params,
        deferred_indexing,
        async_index_builder,
    })
    .into_response()
}

/// Rebuilds the HNSW index of a vector collection, reclaiming memory
/// occupied by tombstoned entries and producing a fresh graph from
/// the current vector storage.
///
/// This is a blocking operation: for large collections it may take
/// several seconds. The response includes the number of entries that
/// were compacted during the rebuild.
#[utoipa::path(
    post,
    path = "/collections/{name}/index/rebuild",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Index rebuilt", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Rebuild failed", body = ErrorResponse)
    )
)]
pub async fn rebuild_index(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match vector_collection_to_write(&state, &name, WriteOperation::Alter).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let result = tokio::task::spawn_blocking(move || collection.rebuild_index()).await;
    match result {
        Ok(Ok(compacted)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "message": "Index rebuilt",
                "collection": name,
                "compacted_entries": compacted
            })),
        )
            .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("rebuild_index", &join_err)),
    }
}

/// Vacuums the HNSW index of a vector collection, removing tombstoned
/// entries and rebuilding the graph from current vectors.
///
/// Semantically equivalent to `POST /collections/{name}/index/rebuild`
/// but exposed under a more intuitive maintenance-oriented name.
///
/// This is a blocking operation: for large collections it may take
/// several seconds.
#[utoipa::path(
    post,
    path = "/collections/{name}/vacuum",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Index vacuumed", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Vacuum failed", body = ErrorResponse)
    )
)]
pub async fn vacuum_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match vector_collection_to_write(&state, &name, WriteOperation::Alter).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let result = tokio::task::spawn_blocking(move || collection.rebuild_index()).await;
    match result {
        Ok(Ok(compacted)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "message": "Index vacuumed",
                "collection": name,
                "compacted_entries": compacted
            })),
        )
            .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("vacuum", &join_err)),
    }
}

/// Compacts the vector storage of a collection, rewriting active vectors
/// into a contiguous layout and reclaiming disk space from deleted entries.
///
/// This is a blocking operation that may involve significant I/O for
/// large, fragmented collections.
#[utoipa::path(
    post,
    path = "/collections/{name}/compact",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Storage compacted", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Compaction failed", body = ErrorResponse)
    )
)]
pub async fn compact_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match vector_collection_to_write(&state, &name, WriteOperation::Alter).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let result = tokio::task::spawn_blocking(move || collection.compact_storage()).await;
    match result {
        Ok(Ok(bytes_reclaimed)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "message": "Storage compacted",
                "collection": name,
                "bytes_reclaimed": bytes_reclaimed
            })),
        )
            .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("compact", &join_err)),
    }
}

/// Reorders the HNSW adjacency lists and vector storage for cache
/// locality so nodes traversed together during search sit close in
/// memory (issue #377). No-op for collections with fewer than 1 000
/// vectors. Recall is preserved — only the physical layout changes.
///
/// This is a blocking operation that may involve significant I/O for
/// large collections.
#[utoipa::path(
    post,
    path = "/collections/{name}/locality/reorder",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Locality reordered", body = Object),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Reorder failed", body = ErrorResponse)
    )
)]
pub async fn reorder_for_locality(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let collection = match vector_collection_to_write(&state, &name, WriteOperation::Alter).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let result = tokio::task::spawn_blocking(move || collection.reorder_for_locality()).await;
    match result {
        Ok(Ok(())) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "message": "Locality reordered",
                "collection": name
            })),
        )
            .into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("reorder", &join_err)),
    }
}

/// Analyze a collection, computing and persisting statistics.
#[utoipa::path(
    post,
    path = "/collections/{name}/analyze",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection analyzed", body = CollectionStatsResponse),
        (status = 400, description = "A read the access gate denied with a client error, or a scope narrowing this read cannot apply (VELES-009)", body = ErrorResponse),
        (status = 403, response = crate::types::WriteRefused),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 409, description = "The collection was deleted since it was looked up (`VELES-040`)", body = ErrorResponse),
        (status = 500, description = "Analysis failed, or a read the access gate denied with an engine error (its own code)", body = ErrorResponse)
    )
)]
pub async fn analyze_collection(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let coll_name = name.clone();
    let state_clone = state.clone();
    // Core asks the read an analysis makes; the write is asked here, first.
    let result = tokio::task::spawn_blocking(move || {
        let db = &state_clone.db;
        db.authorize_write(WriteOperation::Analyze, &coll_name)?;
        db.analyze_collection(&coll_name)
    })
    .await;
    match result {
        Ok(Ok(stats)) => {
            let response = map_stats_to_response(&stats);
            (StatusCode::OK, Json(response)).into_response()
        }
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(join_err) => auto_core_error_response(&worker_failure("analyze_collection", &join_err)),
    }
}

/// Get cached collection statistics (returns 404 if never analyzed).
#[utoipa::path(
    get,
    path = "/collections/{name}/stats",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection statistics", body = CollectionStatsResponse),
        (status = 404, description = "Collection not found (`VELES-002`), or never analyzed", body = ErrorResponse),
        (status = 500, description = "Failed to read stats", body = ErrorResponse)
    )
)]
pub async fn get_collection_stats(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    if let Err(refusal) = authorize_unscoped_read(
        &state,
        &name,
        velesdb_core::observer::QueryOperationKind::Select,
        "collection metadata reads",
    )
    .await
    {
        return auto_core_error_response(&refusal);
    }
    if let Err(missing) = get_collection_or_404(&state, &name).await {
        return missing;
    }
    match state.db.get_collection_stats(&name) {
        Ok(Some(stats)) => {
            let response = map_stats_to_response(&stats);
            (StatusCode::OK, Json(response)).into_response()
        }
        Ok(None) => error_response(
            StatusCode::NOT_FOUND,
            format!("No stats for '{name}'. Run POST /collections/{name}/analyze first."),
        ),
        Err(e) => auto_core_error_response(&e),
    }
}

/// Get health diagnostics for a collection (index readiness, point count).
#[utoipa::path(
    get,
    path = "/collections/{name}/diagnostics",
    tag = "collections",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    responses(
        (status = 200, description = "Collection diagnostics", body = CollectionDiagnosticsResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse)
    )
)]
pub async fn collection_diagnostics(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    // Core asks the read gate itself, before it looks the collection up; the
    // observer may block, hence the blocking pool.
    match run_blocking(move || state.db.collection_diagnostics(&name)).await {
        Ok(Ok(diag)) => (StatusCode::OK, Json(diagnostics_to_response(&diag))).into_response(),
        Ok(Err(e)) => auto_core_error_response(&e),
        Err(worker_died) => worker_died,
    }
}

/// Maps the core diagnostics snapshot to the REST response DTO.
fn diagnostics_to_response(
    diag: &velesdb_core::collection::CollectionDiagnostics,
) -> CollectionDiagnosticsResponse {
    use velesdb_core::collection::IndexHealth;
    let (index_health, index_health_detail) = match &diag.index_health {
        IndexHealth::Healthy => ("healthy".to_string(), None),
        IndexHealth::Empty => ("empty".to_string(), None),
        IndexHealth::NeedsRebuild(reason) => ("needs_rebuild".to_string(), Some(reason.clone())),
        _ => ("unknown".to_string(), None),
    };
    CollectionDiagnosticsResponse {
        has_vectors: diag.has_vectors,
        search_ready: diag.search_ready,
        dimension_configured: diag.dimension_configured,
        point_count: diag.point_count,
        index_health,
        index_health_detail,
    }
}

/// Get current guard-rails configuration.
#[utoipa::path(
    get,
    path = "/guardrails",
    tag = "guardrails",
    responses(
        (status = 200, description = "Current guard-rails config", body = GuardRailsConfigResponse)
    )
)]
pub async fn get_guardrails(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(limits_to_response(&state.db.guardrail_limits()))
}

/// Update guard-rails configuration (partial update).
///
/// Every named field reaches every collection: the per-query limits, the
/// rate limiter and the circuit breaker of the collections already open, and
/// the starting limits of every collection created or opened afterwards
/// (`Database::update_guardrails_with`). Not persisted across a restart.
#[utoipa::path(
    put,
    path = "/guardrails",
    tag = "guardrails",
    request_body = GuardRailsConfigRequest,
    responses(
        (status = 200, description = "Updated guard-rails config", body = GuardRailsConfigResponse),
        (status = 400, description = "Refused limits (`rate_limit_qps` or `circuit_failure_threshold` of 0); nothing changed", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn update_guardrails(
    State(state): State<Arc<AppState>>,
    Json(req): Json<GuardRailsConfigRequest>,
) -> axum::response::Response {
    // The edit, its validation and its propagation are one step in core, so
    // two concurrent partial updates of different fields both land and a
    // refused one changes nothing (EPIC-048).
    match state
        .db
        .update_guardrails_with(|limits| apply_guardrails_update(limits, &req))
    {
        Ok(limits) => Json(limits_to_response(&limits)).into_response(),
        Err(e) => auto_core_error_response(&e),
    }
}

/// Convert `QueryLimits` to the REST response type.
fn limits_to_response(limits: &velesdb_core::guardrails::QueryLimits) -> GuardRailsConfigResponse {
    GuardRailsConfigResponse {
        max_depth: limits.max_depth,
        max_cardinality: limits.max_cardinality,
        memory_limit_bytes: limits.memory_limit_bytes,
        timeout_ms: limits.timeout_ms,
        rate_limit_qps: limits.rate_limit_qps,
        circuit_failure_threshold: limits.circuit_failure_threshold,
        circuit_recovery_seconds: limits.circuit_recovery_seconds,
    }
}

/// Convert core `CollectionStats` to the REST response type.
fn map_stats_to_response(
    stats: &velesdb_core::collection::stats::CollectionStats,
) -> CollectionStatsResponse {
    let column_stats = stats
        .column_stats
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                ColumnStatsResponse {
                    name: v.name.clone(),
                    null_count: v.null_count,
                    distinct_count: v.distinct_count,
                    min_value: v.min_value.clone(),
                    max_value: v.max_value.clone(),
                    avg_size_bytes: v.avg_size_bytes,
                    histogram_buckets: v.histogram.as_ref().map(|h| h.buckets.len()),
                    histogram_stale: v.histogram.as_ref().map(|h| h.stale),
                },
            )
        })
        .collect();

    let index_stats = stats
        .index_stats
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                IndexStatsResponse {
                    name: v.name.clone(),
                    index_type: v.index_type.clone(),
                    entry_count: v.entry_count,
                    depth: v.depth,
                    size_bytes: v.size_bytes,
                },
            )
        })
        .collect();

    CollectionStatsResponse {
        total_points: stats.total_points,
        total_size_bytes: stats.total_size_bytes,
        row_count: stats.row_count,
        deleted_count: stats.deleted_count,
        avg_row_size_bytes: stats.avg_row_size_bytes,
        payload_size_bytes: stats.payload_size_bytes,
        last_analyzed_epoch_ms: stats.last_analyzed_epoch_ms,
        column_stats,
        index_stats,
    }
}

/// Apply partial update fields to query limits.
fn apply_guardrails_update(
    limits: &mut velesdb_core::guardrails::QueryLimits,
    req: &GuardRailsConfigRequest,
) {
    if let Some(v) = req.max_depth {
        limits.max_depth = v;
    }
    if let Some(v) = req.max_cardinality {
        limits.max_cardinality = v;
    }
    if let Some(v) = req.memory_limit_bytes {
        limits.memory_limit_bytes = v;
    }
    if let Some(v) = req.timeout_ms {
        limits.timeout_ms = v;
    }
    if let Some(v) = req.rate_limit_qps {
        limits.rate_limit_qps = v;
    }
    if let Some(v) = req.circuit_failure_threshold {
        limits.circuit_failure_threshold = v;
    }
    if let Some(v) = req.circuit_recovery_seconds {
        limits.circuit_recovery_seconds = v;
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
