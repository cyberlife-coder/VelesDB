//! Search pipeline helpers: request validation, sparse resolution, fusion
//! parsing, and dispatch to core. How the outcome becomes a response and a
//! circuit-breaker record lives in `outcome.rs`.

use axum::{http::StatusCode, response::IntoResponse, Json};
use velesdb_core::api_types::SparseVectorInput;
use velesdb_core::collection::VectorCollection;
use velesdb_core::index::sparse::SparseVector;
use velesdb_core::ReadGrant;

use super::run::SearchOutcome;
use crate::handlers::error_hint::DIMENSION_HINT;
use crate::handlers::helpers::and_scope;
use crate::types::{parse_search_mode, validate_ef_search, ErrorResponse, SearchRequest};
use crate::AppState;

/// The metadata filter of a request, if it gives one.
///
/// # Errors
///
/// A `400` for one that is none.
#[allow(clippy::result_large_err)]
pub(super) fn parse_optional_filter(
    filter_json: Option<&serde_json::Value>,
    onboarding_metrics: &crate::OnboardingMetrics,
) -> Result<Option<velesdb_core::Filter>, axum::response::Response> {
    let filter = filter_json.map(|json| velesdb_core::Filter::from_json_value(json.clone()));
    filter.transpose().map_err(|error| {
        onboarding_metrics.record_filter_parse_error();
        bad_request(error)
    })
}

pub(crate) fn dimension_mismatch_error(
    collection_name: &str,
    expected: usize,
    actual: usize,
) -> ErrorResponse {
    // The code is core's own for this error, not a copy of its text.
    let code = velesdb_core::Error::DimensionMismatch { expected, actual }.code();
    ErrorResponse {
        error: format!(
            "Vector dimension mismatch for collection '{collection_name}': expected {expected}, got {actual}. Hint: {DIMENSION_HINT}."
        ),
        code: Some(code.to_string()),
    }
}

pub(crate) fn validate_query_dimension(
    state: &AppState,
    collection_name: &str,
    expected: usize,
    query_vector: &[f32],
) -> Result<(), ErrorResponse> {
    let actual = query_vector.len();
    if actual == expected {
        return Ok(());
    }
    state.onboarding_metrics.record_dimension_mismatch();
    tracing::warn!(
        collection = %collection_name,
        expected_dimension = expected,
        actual_dimension = actual,
        "Search rejected due to vector dimension mismatch"
    );
    Err(dimension_mismatch_error(collection_name, expected, actual))
}

/// [`validate_query_dimension`] against `collection`, as a `400` response.
#[allow(clippy::result_large_err)]
pub(crate) fn check_query_dimension(
    state: &AppState,
    collection: &VectorCollection,
    query_vector: &[f32],
) -> Result<(), axum::response::Response> {
    let config = collection.config();
    validate_query_dimension(state, &config.name, config.dimension, query_vector)
        .map_err(|error| (StatusCode::BAD_REQUEST, Json(error)).into_response())
}

/// Takes the sparse vector a request searches with, and the name of the index
/// it searches: `sparse_vector` in the index `sparse_index` names or else in
/// the default one, or the one of `sparse_vectors` that `sparse_index` names,
/// or the only one there is, each in the index of its own name.
///
/// # Errors
///
/// What the request leaves in doubt. A search that dropped a sparse vector, or
/// a name, would answer another question than the one asked.
fn take_sparse(req: &mut SearchRequest) -> Result<Option<(String, SparseVectorInput)>, String> {
    let mut named = req.sparse_vectors.take().unwrap_or_default();
    let index = req.sparse_index.take();
    match (req.sparse_vector.take(), index) {
        (Some(_), _) if !named.is_empty() => Err(
            "Both 'sparse_vector' and 'sparse_vectors' are given: a search takes one sparse vector."
                .to_string(),
        ),
        (Some(sparse), index) => Ok(Some((index.unwrap_or_default(), sparse))),
        (None, Some(index)) => match named.remove(&index) {
            Some(sparse) => Ok(Some((index, sparse))),
            None => Err(format!(
                "'sparse_index' is '{index}', and the request holds no sparse vector for it."
            )),
        },
        (None, None) if named.len() > 1 => Err(format!(
            "Ambiguous sparse query: 'sparse_vectors' holds {}, and 'sparse_index' does not say \
             which one to search with.",
            named.len()
        )),
        (None, None) => Ok(named.pop_first()),
    }
}

/// [`take_sparse`], as the engine takes it.
///
/// # Errors
///
/// A `400` naming what is wrong.
#[allow(clippy::result_large_err)]
fn resolve_sparse_input(
    req: &mut SearchRequest,
) -> Result<Option<(String, SparseVector)>, axum::response::Response> {
    take_sparse(req)
        .and_then(|taken| {
            taken
                .map(|(index, sparse)| Ok((index, sparse.into_sparse_vector()?)))
                .transpose()
        })
        .map_err(bad_request)
}

/// A `400` saying `error`.
pub(super) fn bad_request(error: String) -> axum::response::Response {
    let body = ErrorResponse { error, code: None };
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// Parses fusion configuration into a core `FusionStrategy`.
///
/// Defaults to RRF k=60 when no fusion config is provided.
///
/// The strategy names, their aliases, the case rule and the defaults of every
/// parameter the request leaves out are core's grammar,
/// [`velesdb_core::FusionStrategy::from_name`]:
///
/// | Strategy | Aliases | Parameters |
/// |---|---|---|
/// | RRF | `rrf` | `k` (default 60) |
/// | Weighted RRF | `weighted_rrf` | `k` (default 60) + `dense_w`, `sparse_w` as the two per-branch weights (both required) |
/// | Relative Score | `rsf`, `relative_score` | `dense_w`, `sparse_w` (default 0.5 / 0.5; one alone implies its complement) |
/// | Average | `average`, `avg` | — |
/// | Maximum | `maximum`, `max` | — |
/// | Weighted | `weighted` | `avg_w`, `max_w`, `hit_w` (default 0.6 / 0.3 / 0.1) |
///
/// Unknown strategies yield a 400 Bad Request response listing the
/// supported values, as do weights the strategy refuses (negative, non-finite,
/// or not summing to 1.0). This propagates the full
/// `velesdb_core::FusionStrategy` enum to the REST surface (findings
/// PROP-FUS-HYBRID / PROP-FUS-SPARSE).
#[allow(clippy::result_large_err)]
pub(crate) fn parse_fusion_strategy(
    fusion: Option<&crate::types::FusionRequest>,
) -> Result<velesdb_core::FusionStrategy, axum::response::Response> {
    let Some(f) = fusion else {
        return Ok(velesdb_core::FusionStrategy::rrf_default());
    };
    let params = velesdb_core::FusionParams::default()
        .with_rrf_k(f.k)
        .with_avg_weight(f.avg_w)
        .with_max_weight(f.max_w)
        .with_hit_weight(f.hit_w)
        .with_dense_weight(f.dense_w)
        .with_sparse_weight(f.sparse_w);
    // On the two-branch hybrid path the `dense_w`/`sparse_w` pair is already
    // per-branch weights, so `weighted_rrf` reads them directly — both are
    // required, and a missing one surfaces as the core `MissingWeights`
    // refusal rather than an invented default.
    let weights: Option<Vec<f32>> = if f.strategy.eq_ignore_ascii_case("weighted_rrf") {
        f.dense_w.zip(f.sparse_w).map(|(d, s)| vec![d, s])
    } else {
        None
    };
    velesdb_core::FusionStrategy::from_name_with_weights(&f.strategy, params, weights.as_deref())
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: e.to_string(),
                    code: None,
                }),
            )
                .into_response()
        })
}

/// The search quality a request's `mode` names, its `ef_search` checked too.
/// Every shape of search asks for both, those that apply neither included: a
/// value the parser does not read is refused, never ignored (#2267), and an
/// `ef_search` out of its range never reaches the walk of the graph, which
/// would run as wide as asked (#2274).
///
/// # Errors
///
/// A `400` naming what is accepted.
#[allow(clippy::result_large_err)]
pub(super) fn parse_search_tuning(
    req: &SearchRequest,
) -> Result<Option<velesdb_core::SearchQuality>, axum::response::Response> {
    let mode = req.mode.as_deref().map(parse_search_mode).transpose();
    let quality = mode.map_err(bad_request)?;
    req.ef_search
        .map_or(Ok(()), validate_ef_search)
        .map_err(bad_request)?;
    Ok(quality)
}

/// Executes the dense-only search path, honoring filter, ef_search, and the
/// `quality_mode` [`parse_search_tuning`] read in the request's `mode`.
///
/// # Errors
///
/// Returns a 400 response when the query dimension does not match or the
/// filter JSON is malformed.
#[allow(clippy::result_large_err)]
pub(crate) fn execute_dense_search(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: &SearchRequest,
    quality_mode: Option<velesdb_core::SearchQuality>,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    check_query_dimension(state, collection, &req.vector)?;

    // A filter drops neither `mode` nor `ef_search`: the dense read resolves
    // both, `ef_search` winning over `mode`.
    let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;

    let read = velesdb_core::GatedRead::Dense {
        query: &req.vector,
        k: req.top_k,
        ef: req.ef_search,
        quality: quality_mode,
        filter: filter.as_ref(),
    };
    Ok(grant.run(|scope| read.run_on(collection, scope, None)))
}

/// Builds payload-less [`SearchResult`]s from id/score pairs.
///
/// Used by the ids-only fast paths (`search_ids`, `multi_query_search_ids`) so
/// they can reuse the standard `finish_search_ids*` machinery without
/// hydrating payloads that the caller will discard.
pub(crate) fn id_score_results(
    pairs: impl IntoIterator<Item = (u64, f32)>,
) -> Vec<velesdb_core::SearchResult> {
    pairs
        .into_iter()
        .map(|(id, score)| {
            velesdb_core::SearchResult::new(
                velesdb_core::Point::without_payload(id, Vec::new()),
                score,
            )
        })
        .collect()
}

/// Whether `req` names or carries anything sparse, right or wrong.
pub(super) fn has_sparse_input(req: &SearchRequest) -> bool {
    req.sparse_vector.is_some()
        || req.sparse_index.is_some()
        || req.sparse_vectors.as_ref().is_some_and(|m| !m.is_empty())
}

/// Whether an ids-only request can take the `search_ids` fast path.
///
/// Eligible requests are plain dense kNN — no filter, sparse payload,
/// `ef_search` override, or quality `mode` — i.e. exactly the inputs that
/// reach `collection.search()` in [`execute_dense_search`]. Both `search` and
/// `search_ids` run the same HNSW traversal, so the fast path returns an
/// identical id/score ranking; any other shape falls back to the generic
/// pipeline to stay correct. A request carrying a `mode` always falls back,
/// as this path has no quality dispatch of its own.
pub(crate) fn ids_fast_path_eligible(req: &SearchRequest) -> bool {
    !req.vector.is_empty()
        && req.filter.is_none()
        && req.ef_search.is_none()
        && !has_sparse_input(req)
        && req.mode.is_none()
}

/// Ids-only fast path: runs `search_ids` (HNSW traversal without payload
/// hydration) for requests deemed eligible by [`ids_fast_path_eligible`].
///
/// # Errors
///
/// Returns a 400 response when the query dimension does not match.
#[allow(clippy::result_large_err)]
pub(crate) fn execute_dense_search_ids(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: &SearchRequest,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    check_query_dimension(state, collection, &req.vector)?;
    Ok(grant.run(|_| {
        let scored = collection.search_ids(&req.vector, req.top_k)?;
        Ok(id_score_results(
            scored.into_iter().map(|s| (s.id, s.score)),
        ))
    }))
}

/// Runs a `/search/ids` body: [`execute_dense_search_ids`] when it can, else
/// as `/search` does.
///
/// # Errors
///
/// As [`execute_search_request`].
#[allow(clippy::result_large_err)]
pub(super) fn execute_search_ids_request(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: SearchRequest,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    if ids_fast_path_eligible(&req) {
        return execute_dense_search_ids(state, grant, collection, &req);
    }
    execute_search_request(state, grant, collection, req)
}

/// Runs a `/search` body: dense, sparse, or both fused, by the vectors it
/// holds.
///
/// # Errors
///
/// The `400` of a body no search can run.
#[allow(clippy::result_large_err)]
pub(crate) fn execute_search_request(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    mut req: SearchRequest,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    let quality_mode = parse_search_tuning(&req)?;
    let sparse = resolve_sparse_input(&mut req)?;
    let req = &req;
    match (req.vector.is_empty(), sparse) {
        (false, Some((index, sparse))) => {
            execute_hybrid_sparse(state, grant, collection, req, &sparse, &index)
        }
        (false, None) => execute_dense_search(state, grant, collection, req, quality_mode),
        (true, Some((index, sparse))) => {
            execute_sparse_search(state, grant, collection, req, &sparse, &index)
        }
        (true, None) => Err(bad_request(
            "Either 'vector' or 'sparse_vector' must be provided".to_string(),
        )),
    }
}

/// Sparse-only search path: the request's metadata filter, AND-ed with the
/// read gate's scope filter when there is one ([`and_scope`]), admits the
/// hits inside core's walk (`VectorCollection::sparse_search_with_filter`),
/// so the best `top_k` matching, in-scope hits are returned however far
/// below the best they rank.
#[allow(clippy::result_large_err)]
fn execute_sparse_search(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: &SearchRequest,
    sparse_query: &SparseVector,
    index_name: &str,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;
    Ok(grant.run(|scope| match and_scope(filter, scope) {
        Some(filter) => {
            collection.sparse_search_with_filter(sparse_query, req.top_k, index_name, &filter)
        }
        None => collection.sparse_search(sparse_query, req.top_k, index_name),
    }))
}

/// Hybrid dense+sparse search path with dimension validation and fusion.
#[allow(clippy::result_large_err)]
fn execute_hybrid_sparse(
    state: &AppState,
    grant: ReadGrant,
    collection: &VectorCollection,
    req: &SearchRequest,
    sparse_query: &SparseVector,
    index_name: &str,
) -> SearchOutcome<Vec<velesdb_core::SearchResult>> {
    check_query_dimension(state, collection, &req.vector)?;
    let strategy = parse_fusion_strategy(req.fusion.as_ref())?;
    // The request's metadata filter applies to BOTH branches (dense pre-filter
    // + sparse post-filter) inside core; it was previously never read on this
    // path, silently returning unfiltered hybrid results.
    let filter = parse_optional_filter(req.filter.as_ref(), &state.onboarding_metrics)?;
    Ok(grant.run(|_| {
        collection.hybrid_sparse_search_filtered(
            &req.vector,
            sparse_query,
            req.top_k,
            index_name,
            &strategy,
            filter.as_ref(),
        )
    }))
}

#[cfg(test)]
#[path = "parse_fusion_strategy_tests.rs"]
mod parse_fusion_strategy_tests;
