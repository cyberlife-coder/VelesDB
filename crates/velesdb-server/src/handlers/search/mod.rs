//! Search handlers for vector similarity, text, and hybrid search.

mod admission;
pub(crate) mod batch;
mod budget;
pub(crate) mod multi;
mod outcome;
mod pipeline;
mod workers;

#[cfg(test)]
#[path = "build_fusion_strategy_tests.rs"]
mod build_fusion_strategy_tests;
#[cfg(test)]
#[path = "hybrid_rrf_k_request_tests.rs"]
mod hybrid_rrf_k_request_tests;
#[cfg(test)]
#[path = "timed_search_tests.rs"]
mod timed_search_tests;

use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Json,
};
use std::sync::Arc;
use velesdb_core::collection::VectorCollection;
use velesdb_core::ReadGrant;

use crate::types::{
    HybridSearchRequest, HybridSearchRequestWithRrf, SearchIdsResponse, SearchRequest,
    SearchResponse, TextSearchRequest,
};
use crate::AppState;

use admission::{admit_search, admit_search_within, SearchRead};
use budget::RequestBudget;
use outcome::{finish_search_ids_with_cb, finish_search_with_cb, search_timeout_response};
use pipeline::{
    check_query_dimension, execute_dense_search_ids, execute_search_request,
    ids_fast_path_eligible, parse_mode_or_400, parse_optional_filter, validate_ef_search_or_400,
};
use workers::{run_blocking_search, run_search_with_optional_timeout, SearchOutcome};

#[allow(unused_imports)]
pub use batch::__path_batch_search;
pub use batch::batch_search;
#[allow(unused_imports)]
pub use multi::__path_multi_query_search;
#[allow(unused_imports)]
pub use multi::__path_multi_query_search_ids;
pub use multi::{multi_query_search, multi_query_search_ids};

/// The `mode` and `ef_search` of a `/search` or `/search/ids` body, checked
/// before the circuit breaker could count a bad one as the collection's
/// failure (#2267).
#[allow(clippy::result_large_err)]
fn parse_search_tuning(
    state: &AppState,
    req: &SearchRequest,
) -> Result<Option<velesdb_core::SearchQuality>, axum::response::Response> {
    let quality_mode = parse_mode_or_400(state, req.mode.as_deref())?;
    validate_ef_search_or_400(state, req.ef_search)?;
    Ok(quality_mode)
}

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
#[allow(clippy::result_large_err)]
pub async fn search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<SearchRequest>,
) -> impl IntoResponse {
    let start = std::time::Instant::now();
    let read = SearchRead::of(&req);
    let run = run_search_body(&state, &headers, &name, &read, req, execute_search_request);
    match run.await {
        Ok((collection, result)) => {
            finish_search_with_cb(&state, &name, start, &collection, result)
        }
        Err(refusal) => refusal,
    }
}

/// How a `/search` or `/search/ids` body is searched, once admitted.
type SearchBody = fn(
    &AppState,
    ReadGrant,
    &VectorCollection,
    &mut SearchRequest,
    Option<velesdb_core::SearchQuality>,
) -> SearchOutcome;

/// Admits a `/search` or `/search/ids` body and runs `search` on it, all
/// within the request's `timeout_ms`.
///
/// The search runs on a blocking worker, so the async runtime stays
/// responsive and the timer can fire. See
/// `run_search_with_optional_timeout` for the cancellation contract.
///
/// # Errors
///
/// The response of a request refused before any search ran, or of one that
/// ran out of time. The handlers record neither with the circuit breaker:
/// [`search_timeout_response`] has done so when the time was the server's.
#[allow(clippy::result_large_err)]
async fn run_search_body(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    name: &str,
    read: &SearchRead,
    mut req: SearchRequest,
    search: SearchBody,
) -> Result<
    (
        VectorCollection,
        velesdb_core::Result<Vec<velesdb_core::SearchResult>>,
    ),
    axum::response::Response,
> {
    let mut budget = RequestBudget::new(req.timeout_ms);
    let (grant, collection) = admit_search_within(&mut budget, state, headers, name, read).await?;
    let quality_mode = parse_search_tuning(state, &req)?;

    // Read once: a limit changed while the search runs is not the one that
    // stopped it.
    let limits = collection.guard_rails().limits();
    let timer_ms = budget.search_timer_ms(&limits);
    let (state_for_work, collection_for_work) = (Arc::clone(state), collection.clone());
    let work = move || {
        let state = &state_for_work;
        search(state, grant, &collection_for_work, &mut req, quality_mode)
    };
    let outcome = run_search_with_optional_timeout(timer_ms, work)
        .await
        .unwrap_or_else(|workers::TimeoutElapsed| {
            let ran_for = timer_ms.unwrap_or_default();
            Err(search_timeout_response(&collection, &limits, name, ran_for))
        });
    match outcome {
        Ok(result) => Ok((collection, result)),
        Err(refusal) => {
            state.operational_metrics.inc_errors();
            Err(refusal)
        }
    }
}

/// Owned-request variant for `/search/ids`: takes the `search_ids` fast path
/// (no payload hydration) for plain dense requests, otherwise falls back to
/// the generic pipeline.
///
/// Neither path touches the circuit breaker. Their `Err` refuses the request
/// before any search runs — a bad body (a wrong dimension, a bad filter,
/// sparse input or fusion) —
/// and is never the collection's failure; the core outcome in `Ok` is
/// recorded by [`finish_search_ids_with_cb`], which counts only an engine
/// failure (`CircuitBreaker::record_error`).
#[allow(clippy::result_large_err)]
fn execute_search_ids_owned(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: &mut SearchRequest,
    quality_mode: Option<velesdb_core::SearchQuality>,
) -> SearchOutcome {
    if ids_fast_path_eligible(req) {
        return execute_dense_search_ids(state, grant, collection, req);
    }
    execute_search_request(state, grant, collection, req, quality_mode)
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
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
#[allow(clippy::result_large_err)]
pub async fn text_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<TextSearchRequest>,
) -> impl IntoResponse {
    let admitted = admit_search(&state, &headers, &name, &SearchRead::TEXT).await;
    let (grant, collection) = match admitted {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    let start = std::time::Instant::now();

    // F-01 / F-03 sweep: the BM25 text search is CPU-bound and was
    // previously executed on the async runtime thread. Move it to a
    // blocking worker so concurrent requests do not stall.
    let filter_json = req.filter.clone();
    let query = req.query.clone();
    let top_k = req.top_k;
    let collection_for_work = collection.clone();
    let state_for_work = Arc::clone(&state);

    let work_result = run_blocking_search(move || {
        let filter =
            parse_optional_filter(filter_json.as_ref(), &state_for_work.onboarding_metrics)?;
        let read = velesdb_core::GatedRead::Text {
            query: &query,
            k: top_k,
            filter: filter.as_ref(),
        };
        Ok(grant.run(|scope| read.run_on(&collection_for_work, scope, None)))
    })
    .await;

    let search_result = match work_result {
        Ok(inner) => inner,
        Err(resp) => {
            state.operational_metrics.inc_errors();
            return resp;
        }
    };

    finish_search_with_cb(&state, &name, start, &collection, search_result)
}

/// Hybrid search combining vector similarity and BM25 text search.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/hybrid",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = HybridSearchRequestWithRrf,
    responses(
        (status = 200, description = "Hybrid search results", body = SearchResponse),
        (status = 429, description = "The client's rate limit", body = crate::types::ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = crate::types::ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = crate::types::ErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::ErrorResponse),
        (status = 400, description = "Invalid request", body = crate::types::ErrorResponse),
        (status = 422, response = crate::types::MalformedBody)
    )
)]
#[allow(clippy::result_large_err)]
pub async fn hybrid_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<HybridSearchRequestWithRrf>,
) -> impl IntoResponse {
    let admitted = admit_search(&state, &headers, &name, &SearchRead::HYBRID).await;
    let (grant, collection) = match admitted {
        Ok(admitted) => admitted,
        Err(resp) => return resp,
    };

    let start = std::time::Instant::now();

    if let Err(resp) = check_query_dimension(&state, &collection, &req.base.vector) {
        state.operational_metrics.inc_errors();
        return resp;
    }

    // F-01 / F-03 sweep: the hybrid BM25 + dense path is CPU-bound
    // (filter parsing, text index lookup, dense HNSW search, fusion).
    // Move the whole closure to a blocking worker so the async
    // runtime stays responsive.
    let state_for_work = Arc::clone(&state);
    let collection_for_work = collection.clone();
    let HybridSearchRequestWithRrf { base, rrf_k } = req;
    let HybridSearchRequest {
        vector,
        query,
        top_k,
        vector_weight,
        filter,
    } = base;

    let work_result = run_blocking_search(move || {
        let filter = parse_optional_filter(filter.as_ref(), &state_for_work.onboarding_metrics)?;
        let read = velesdb_core::GatedRead::Hybrid {
            vector: &vector,
            text: &query,
            k: top_k,
            alpha: Some(vector_weight),
            filter: filter.as_ref(),
        };
        Ok(grant.run(|scope| read.run_on(&collection_for_work, scope, rrf_k)))
    })
    .await;

    let search_result = match work_result {
        Ok(inner) => inner,
        Err(resp) => {
            state.operational_metrics.inc_errors();
            return resp;
        }
    };

    finish_search_with_cb(&state, &name, start, &collection, search_result)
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
#[allow(clippy::result_large_err)]
pub async fn search_ids(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<SearchRequest>,
) -> impl IntoResponse {
    let start = std::time::Instant::now();

    let read = if ids_fast_path_eligible(&req) {
        SearchRead::IDS_ONLY
    } else {
        SearchRead::of(&req)
    };
    let run = run_search_body(
        &state,
        &headers,
        &name,
        &read,
        req,
        execute_search_ids_owned,
    );
    match run.await {
        Ok((collection, result)) => {
            finish_search_ids_with_cb(&state, &name, start, &collection, result)
        }
        Err(refusal) => refusal,
    }
}
