//! Search handlers for vector similarity, text, and hybrid search.

mod admission;
pub(crate) mod batch;
mod budget;
pub(crate) mod multi;
mod outcome;
mod pipeline;
mod run;

#[cfg(test)]
#[path = "build_fusion_strategy_tests.rs"]
mod build_fusion_strategy_tests;
#[cfg(test)]
#[path = "hybrid_rrf_k_request_tests.rs"]
mod hybrid_rrf_k_request_tests;

use axum::{
    extract::{Path, State},
    response::Response,
    Json,
};
use std::sync::Arc;
use velesdb_core::collection::VectorCollection;
use velesdb_core::{GatedRead, ReadGrant};

use crate::types::{
    HybridSearchRequest, SearchIdsResponse, SearchRequest, SearchResponse, TextSearchRequest,
};
use crate::AppState;

use admission::SearchRead;
use outcome::{answer_ids, answer_rows};
use pipeline::{
    check_query_dimension, execute_search_ids_request, execute_search_request,
    ids_fast_path_eligible, parse_optional_filter,
};
use run::SearchCall;

#[allow(unused_imports)]
pub use batch::__path_batch_search;
pub use batch::batch_search;
#[allow(unused_imports)]
pub use multi::__path_multi_query_search;
#[allow(unused_imports)]
pub use multi::__path_multi_query_search_ids;
pub use multi::{multi_query_search, multi_query_search_ids};

/// Search for similar vectors.
///
/// Auto-detects search mode:
/// - **Dense**: `vector` only (existing behavior)
/// - **Sparse**: `sparse_vector` only
/// - **Hybrid**: both `vector` and `sparse_vector` (fused via RRF/RSF)
#[utoipa::path(
    post,
    path = "/collections/{name}/search",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = SearchRequest,
    responses(
        (status = 200, description = "Search results", body = SearchResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = crate::types::ErrorResponse),
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 400, description = "Invalid request", body = crate::types::ErrorResponse),
        (
            status = 422,
            description = "A field of the wrong type, such as a negative or non-integer ef_search",
            body = String,
            content_type = "text/plain"
        )
    )
)]
pub async fn search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<SearchRequest>,
) -> Response {
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::of(&req),
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        execute_search_request(state, grant, collection, req)
    };
    call.run(search, answer_rows).await
}

/// Search using BM25 full-text search.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/text",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = TextSearchRequest,
    responses(
        (status = 200, description = "Text search results", body = SearchResponse),
        (status = 400, description = "Invalid request", body = crate::types::ErrorResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = crate::types::ErrorResponse),
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn text_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<TextSearchRequest>,
) -> Response {
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::TEXT,
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;
        let read = GatedRead::Text {
            query: &req.query,
            k: req.top_k,
            filter: filter.as_ref(),
        };
        Ok(grant.run(|scope| read.run_on(collection, scope, None)))
    };
    call.run(search, answer_rows).await
}

/// Hybrid search combining vector similarity and BM25 text search.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/hybrid",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = HybridSearchRequest,
    responses(
        (status = 200, description = "Hybrid search results", body = SearchResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = crate::types::ErrorResponse),
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 400, description = "Invalid request", body = crate::types::ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
pub async fn hybrid_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<HybridSearchRequest>,
) -> Response {
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::HYBRID,
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        check_query_dimension(state, collection, &req.vector)?;
        let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;
        let read = GatedRead::Hybrid {
            vector: &req.vector,
            text: &req.query,
            k: req.top_k,
            alpha: Some(req.vector_weight),
            filter: filter.as_ref(),
        };
        Ok(grant.run(|scope| read.run_on(collection, scope, req.rrf_k)))
    };
    call.run(search, answer_rows).await
}

/// Lightweight search returning only IDs and scores (no payload hydration).
///
/// Accepts the same request body as the standard `/search` endpoint, for a
/// dense, sparse or hybrid search. `mode` is checked on every shape but
/// applied only to a dense search with neither a `filter` nor `ef_search`:
/// `ef_search` wins over it, and a filtered search applies neither (#457).
#[utoipa::path(
    post,
    path = "/collections/{name}/search/ids",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = SearchRequest,
    responses(
        (status = 200, description = "IDs-only search results", body = SearchIdsResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = crate::types::ErrorResponse),
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 400, description = "Invalid request", body = crate::types::ErrorResponse),
        (
            status = 422,
            description = "A field of the wrong type, such as a negative or non-integer ef_search",
            body = String,
            content_type = "text/plain"
        )
    )
)]
pub async fn search_ids(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<SearchRequest>,
) -> Response {
    let read = if ids_fast_path_eligible(&req) {
        SearchRead::IDS_ONLY
    } else {
        SearchRead::of(&req)
    };
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read,
        timeout_ms: req.timeout_ms,
    };
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        execute_search_ids_request(state, grant, collection, req)
    };
    call.run(search, answer_ids).await
}
