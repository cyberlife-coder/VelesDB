//! Batch search handler: multiple vector queries in a single request.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use std::sync::Arc;
use std::time::Instant;
use velesdb_core::collection::VectorCollection;
use velesdb_core::ReadGrant;

use crate::types::{
    BatchSearchRequest, BatchSearchResponse, ErrorResponse, SearchRequest, SearchResponse,
};
use crate::AppState;

use super::admission::SearchRead;
use super::outcome::{build_search_response, record_if_empty};
use super::pipeline::validate_query_dimension;
use super::run::SearchCall;
use crate::handlers::error_hint::FILTER_HINT;

/// Batch search for multiple vectors.
#[utoipa::path(
    post,
    path = "/collections/{name}/search/batch",
    tag = "search",
    params(
        ("name" = String, Path, description = "Collection name")
    ),
    request_body = BatchSearchRequest,
    responses(
        (status = 200, description = "Batch search results", body = BatchSearchResponse),
        (status = 408, description = "The request's own timeout_ms ran out", body = ErrorResponse),
        (status = 429, description = "The client's rate limit", body = ErrorResponse),
        (status = 500, description = "An engine fault (storage, I/O, internal)", body = ErrorResponse),
        (status = 503, description = "The circuit breaker is open, or a guard rail the engine could not carry stopped the search", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 400, description = "Invalid request", body = ErrorResponse),
        (
            status = 422,
            description = "A field of the wrong type in an entry, such as a negative ef_search",
            body = String,
            content_type = "text/plain"
        )
    )
)]
pub async fn batch_search(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<BatchSearchRequest>,
) -> Response {
    let started = Instant::now();
    let call = SearchCall {
        state: &state,
        headers: &headers,
        name: &name,
        read: SearchRead::BATCH,
        timeout_ms: req.timeout_ms,
    };
    let searches = req.searches;
    let top_ks: Vec<usize> = searches.iter().map(|search| search.top_k).collect();
    let search = move |state: &AppState, grant: ReadGrant, collection: &VectorCollection| {
        validate_batch_queries(state, collection, &searches)?;
        let filters = parse_batch_filters(state, &searches)?;
        let queries: Vec<&[f32]> = searches.iter().map(|s| s.vector.as_slice()).collect();
        let max_top_k = searches.iter().map(|s| s.top_k).max().unwrap_or(10);
        Ok(grant.run(|_| run_batch_search(collection, &queries, max_top_k, &filters)))
    };
    let answer = |state: &AppState, results| {
        let results = build_batch_responses(state, results, &top_ks);
        let timing_ms = started.elapsed().as_secs_f64() * 1000.0;
        Json(BatchSearchResponse { results, timing_ms }).into_response()
    };
    call.run(search, answer).await
}

/// Dispatch a batch search to the throughput-optimized parallel kernel when no
/// query carries a filter, falling back to the per-query filtered kernel
/// otherwise. Both paths share the same HNSW traversal, so results are
/// identical for the unfiltered case — only the rayon parallelism differs.
fn run_batch_search(
    collection: &VectorCollection,
    queries: &[&[f32]],
    max_top_k: usize,
    filters: &[Option<velesdb_core::Filter>],
) -> velesdb_core::Result<Vec<Vec<velesdb_core::SearchResult>>> {
    if filters.iter().all(Option::is_none) {
        collection.search_batch_parallel(queries, max_top_k)
    } else {
        collection.search_batch_with_filters(queries, max_top_k, filters)
    }
}

/// Refuses a batch one of whose entries has a vector of another dimension, or
/// a field a batch does not apply: an answer would pass for one that did.
///
/// # Errors
///
/// A `400` naming the index of the first.
#[allow(clippy::result_large_err)]
fn validate_batch_queries(
    state: &AppState,
    collection: &VectorCollection,
    searches: &[SearchRequest],
) -> Result<(), Response> {
    let config = collection.config();
    for (idx, search) in searches.iter().enumerate() {
        validate_query_dimension(state, &config.name, config.dimension, &search.vector)
            .map_err(|error| invalid_batch_query(idx, &error.error, error.code))?;
        if let Some(field) = field_not_applied(search) {
            let error = format!(
                "a batch applies 'vector', 'top_k' and 'filter' to an entry, not '{field}': \
                 send that search to '/search'"
            );
            return Err(invalid_batch_query(idx, &error, None));
        }
    }
    Ok(())
}

/// The first field `search` sets that a batch does not apply to its entries.
fn field_not_applied(search: &SearchRequest) -> Option<&'static str> {
    let set = [
        ("mode", search.mode.is_some()),
        ("ef_search", search.ef_search.is_some()),
        ("timeout_ms", search.timeout_ms.is_some()),
        ("fusion", search.fusion.is_some()),
        ("sparse_vector", search.sparse_vector.is_some()),
        ("sparse_vectors", search.sparse_vectors.is_some()),
        ("sparse_index", search.sparse_index.is_some()),
    ];
    set.into_iter()
        .find_map(|(field, set)| set.then_some(field))
}

/// The 400 answering the batch query at `idx`.
fn invalid_batch_query(idx: usize, error: &str, code: Option<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorResponse {
            error: format!("Invalid query at index {idx}: {error}"),
            code,
        }),
    )
        .into_response()
}

/// Parse filters from each search in a batch request.
#[allow(clippy::result_large_err)]
fn parse_batch_filters(
    state: &AppState,
    searches: &[SearchRequest],
) -> Result<Vec<Option<velesdb_core::Filter>>, Response> {
    searches
        .iter()
        .enumerate()
        .map(|(idx, search)| {
            let Some(filter_json) = &search.filter else {
                return Ok(None);
            };
            serde_json::from_value(filter_json.clone())
                .map(Some)
                .map_err(|e| {
                    state.onboarding_metrics.record_filter_parse_error();
                    (
                        StatusCode::BAD_REQUEST,
                        Json(ErrorResponse {
                            error: format!(
                                "Invalid filter at index {idx}: {e}. Hint: {FILTER_HINT}."
                            ),
                            code: None,
                        }),
                    )
                        .into_response()
                })
        })
        .collect()
}

/// Convert batch search results into response objects, recording metrics for empty results.
fn build_batch_responses(
    state: &AppState,
    batch_results: Vec<Vec<velesdb_core::SearchResult>>,
    top_ks: &[usize],
) -> Vec<SearchResponse> {
    debug_assert_eq!(
        batch_results.len(),
        top_ks.len(),
        "search_batch_with_filters must return one result-vec per query"
    );
    batch_results
        .into_iter()
        .zip(top_ks)
        .map(|(mut results, &top_k)| {
            record_if_empty(state, &results);
            results.truncate(top_k);
            build_search_response(results)
        })
        .collect()
}
