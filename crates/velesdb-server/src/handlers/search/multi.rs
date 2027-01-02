//! Multi-query search handler: fuse results from multiple query vectors.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use std::sync::Arc;
use velesdb_core::collection::VectorCollection;
use velesdb_core::ReadGrant;

use crate::types::{ErrorResponse, MultiQuerySearchRequest, SearchIdsResponse, SearchResponse};
use crate::AppState;

use super::admission::SearchRead;
use super::outcome::{answer_ids, answer_rows};
use super::pipeline::{
    bad_request, id_score_results, parse_optional_filter, validate_query_dimension,
};
use super::run::SearchCall;

/// Build the `FusionStrategy` a multi-query request asks for, or the message
/// explaining why it cannot be built.
///
/// A pure function of the request body: the caller makes its message a
/// response.
///
/// The name, its aliases and the weight rules are core's
/// ([`velesdb_core::FusionStrategy::from_name`]), and its message is reported
/// verbatim, so the server never carries a second, driftable copy of either.
/// The weighted strategies therefore go through their validating
/// constructors: struct literals accepted any `f32` the JSON body carried, so
/// a negative weight, a set that did not sum to 1.0, or a non-finite value
/// reached the fusion kernel and came back as a silently wrong ranking
/// instead of an error (#2095).
pub(super) fn build_fusion_strategy(
    req: &MultiQuerySearchRequest,
) -> Result<velesdb_core::FusionStrategy, String> {
    let reads_branch_weights = ["weighted_rrf", "relative_score", "rsf"]
        .iter()
        .any(|name| req.strategy.eq_ignore_ascii_case(name));
    if reads_branch_weights
        && req
            .branch_weights
            .as_ref()
            .is_some_and(|w| !w.is_empty() && w.len() != req.vectors.len())
    {
        return Err(format!(
            "{} requires one weight per query vector: {} weights for {} vectors",
            req.strategy,
            req.branch_weights.as_ref().map_or(0, Vec::len),
            req.vectors.len(),
        ));
    }
    let params = velesdb_core::FusionParams::default()
        .with_rrf_k(Some(req.rrf_k))
        .with_avg_weight(Some(req.avg_weight))
        .with_max_weight(Some(req.max_weight))
        .with_hit_weight(Some(req.hit_weight))
        .with_dense_weight(Some(req.dense_weight))
        .with_sparse_weight(Some(req.sparse_weight));
    velesdb_core::FusionStrategy::from_name_with_weights(
        &req.strategy,
        params,
        req.branch_weights.as_deref(),
    )
    .map_err(|e| e.to_string())
}

/// The fusion `req` asks for, its query vectors checked too.
///
/// # Errors
///
/// A `400` for a strategy or weights that are none, or naming the first
/// vector of another dimension.
#[allow(clippy::result_large_err)]
fn prepare_multi_query(
    state: &AppState,
    collection: &VectorCollection,
    req: &MultiQuerySearchRequest,
) -> Result<velesdb_core::FusionStrategy, Response> {
    let strategy = build_fusion_strategy(req).map_err(bad_request)?;
    let config = collection.config();
    for (idx, vector) in req.vectors.iter().enumerate() {
        validate_query_dimension(state, &config.name, config.dimension, vector).map_err(
            |mut error| {
                error.error = format!("Invalid query vector at index {idx}: {}", error.error);
                (StatusCode::BAD_REQUEST, Json(error)).into_response()
            },
        )?;
    }
    Ok(strategy)
}

/// Multi-query search with fusion strategies.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/multi",
    tag = "search",
    params(("name" = String, Path, description = "Collection name")),
    request_body = MultiQuerySearchRequest,
    responses(
        (status = 200, description = "Multi-query search results", body = SearchResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = ErrorResponse),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 429, description = "The client's rate limit", body = ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn multi_query_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<MultiQuerySearchRequest>,
) -> Response {
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::MULTI_QUERY,
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        let strategy = prepare_multi_query(state, collection, &req)?;
        let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;
        let queries: Vec<&[f32]> = req.vectors.iter().map(Vec::as_slice).collect();
        Ok(grant
            .run(|_| collection.multi_query_search(&queries, req.top_k, strategy, filter.as_ref())))
    };
    call.run(search, answer_rows).await
}

/// Multi-query fusion search returning only ids and scores (no payloads).
///
/// Faster than `/search/multi` when payloads are not needed: the core
/// `multi_query_search_ids` kernel skips payload hydration. Metadata filters
/// are not supported here — use `/search/multi` for filtered fusion.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/multi/ids",
    tag = "search",
    params(("name" = String, Path, description = "Collection name")),
    request_body = MultiQuerySearchRequest,
    responses(
        (status = 200, description = "Multi-query ids-only results", body = SearchIdsResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = ErrorResponse),
        (status = 429, description = "The client's rate limit", body = ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = ErrorResponse),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn multi_query_search_ids(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<MultiQuerySearchRequest>,
) -> Response {
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::MULTI_QUERY,
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        let strategy = prepare_multi_query(state, collection, &req)?;
        // The ids-only kernel takes no filter: one is refused, never dropped.
        if req.filter.is_some() {
            return Err(bad_request(
                "Metadata filters are not supported on /search/multi/ids; \
                 use /search/multi for filtered multi-query search."
                    .to_string(),
            ));
        }
        let queries: Vec<&[f32]> = req.vectors.iter().map(Vec::as_slice).collect();
        Ok(grant.run(|_| {
            collection
                .multi_query_search_ids(&queries, req.top_k, strategy)
                .map(id_score_results)
        }))
    };
    call.run(search, answer_ids).await
}
