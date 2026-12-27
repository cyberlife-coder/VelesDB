//! Search pipeline helpers: request validation, sparse resolution, fusion
//! parsing, and dispatch to core. How the outcome becomes a response and a
//! circuit-breaker record lives in `outcome.rs`.

use axum::{http::StatusCode, response::IntoResponse, Json};
use velesdb_core::collection::VectorCollection;
use velesdb_core::index::sparse::DEFAULT_SPARSE_INDEX_NAME;

use super::outcome::read_refused;
use crate::handlers::helpers::{and_scope, scope_unsupported};
use crate::types::{parse_search_mode, validate_ef_search, ErrorResponse, SearchRequest};
use crate::AppState;

/// Parse a JSON value into a `Filter`, returning a 400 response on failure.
#[allow(clippy::result_large_err)]
pub(crate) fn parse_filter_or_400(
    filter_json: &serde_json::Value,
    onboarding_metrics: &crate::OnboardingMetrics,
) -> Result<velesdb_core::Filter, axum::response::Response> {
    velesdb_core::Filter::from_json_value(filter_json.clone()).map_err(|error| {
        onboarding_metrics.record_filter_parse_error();
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse { error, code: None }),
        )
            .into_response()
    })
}

/// Parse an optional metadata filter: `None` stays `None`, `Some(json)` is
/// parsed via [`parse_filter_or_400`] (yielding a 400 response on error).
#[allow(clippy::result_large_err)]
pub(crate) fn parse_optional_filter(
    filter_json: Option<&serde_json::Value>,
    onboarding_metrics: &crate::OnboardingMetrics,
) -> Result<Option<velesdb_core::Filter>, axum::response::Response> {
    match filter_json {
        Some(fj) => parse_filter_or_400(fj, onboarding_metrics).map(Some),
        None => Ok(None),
    }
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
            "Vector dimension mismatch for collection '{collection_name}': expected {expected}, got {actual}. Hint: use embeddings with the same dimension as the collection or create a new collection with the target dimension."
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

/// Resolves sparse input from a `SearchRequest`, validating ambiguity rules.
///
/// Returns `Ok(Some(SparseVector))` for valid sparse input, `Ok(None)` if no
/// sparse input was provided, or `Err(Response)` on validation failure.
#[allow(clippy::result_large_err)]
pub(crate) fn resolve_sparse_input(
    req: &mut SearchRequest,
) -> Result<Option<velesdb_core::index::sparse::SparseVector>, axum::response::Response> {
    let raw = if req.sparse_vector.is_some() {
        req.sparse_vector.take()
    } else if let Some(ref mut m) = req.sparse_vectors {
        if m.len() > 1 && req.sparse_index.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!(
                        "Ambiguous sparse query: {} named sparse vectors supplied but \
                         'sparse_index' was not specified. \
                         Provide 'sparse_index' to select which one to use, \
                         or supply a single 'sparse_vector'.",
                        m.len()
                    ),
                    code: None,
                }),
            )
                .into_response());
        }
        if let Some(ref idx_name) = req.sparse_index {
            m.remove(idx_name.as_str())
        } else {
            m.pop_first().map(|(_, v)| v)
        }
    } else {
        None
    };

    match raw {
        Some(sv_input) => match sv_input.into_sparse_vector() {
            Ok(sv) => Ok(Some(sv)),
            Err(e) => Err((
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: e,
                    code: None,
                }),
            )
                .into_response()),
        },
        None => Ok(None),
    }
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

/// Parses a search request's `mode`, or counts a request error and answers
/// `400` naming the accepted forms. The `/search` and `/search/ids` handlers
/// run it after the circuit breaker's pre-check, before the section whose
/// failures the breaker counts, and before choosing a shape: a mode the
/// parser rejects fails every shape, including the sparse and hybrid ones
/// that do not apply it, never silently, and never as the collection's
/// failure (#2267).
#[allow(clippy::result_large_err)]
pub(crate) fn parse_mode_or_400(
    state: &AppState,
    mode: Option<&str>,
) -> Result<Option<velesdb_core::SearchQuality>, axum::response::Response> {
    mode.map(parse_search_mode).transpose().map_err(|error| {
        state.operational_metrics.inc_errors();
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse { error, code: None }),
        )
            .into_response()
    })
}

/// Validates a search request's `ef_search` against the documented range, or
/// counts a request error and answers `400` naming it. Run alongside
/// [`parse_mode_or_400`], before the circuit breaker could count a value it
/// rejects as the collection's failure: an out-of-range `ef_search` —
/// `usize::MAX` from a client, say — must never reach the HNSW traversal it
/// would otherwise run uncapped (#2274).
#[allow(clippy::result_large_err)]
pub(crate) fn validate_ef_search_or_400(
    state: &AppState,
    ef_search: Option<usize>,
) -> Result<(), axum::response::Response> {
    let Some(ef) = ef_search else {
        return Ok(());
    };
    validate_ef_search(ef).map_err(|error| {
        state.operational_metrics.inc_errors();
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse { error, code: None }),
        )
            .into_response()
    })
}

/// Executes the dense-only search path, honoring filter, ef_search, and the
/// `quality_mode` [`parse_mode_or_400`] parsed from the request's `mode`.
///
/// # Errors
///
/// Returns a 400 response when the query dimension does not match or the
/// filter JSON is malformed.
#[allow(clippy::result_large_err)]
pub(crate) fn execute_dense_search(
    state: &AppState,
    name: &str,
    collection: &VectorCollection,
    req: &SearchRequest,
    quality_mode: Option<velesdb_core::SearchQuality>,
) -> Result<velesdb_core::Result<Vec<velesdb_core::SearchResult>>, axum::response::Response> {
    let expected_dimension = collection.config().dimension;
    if let Err(error) = validate_query_dimension(state, name, expected_dimension, &req.vector) {
        return Err((StatusCode::BAD_REQUEST, Json(error)).into_response());
    }

    // Parse the optional metadata filter up front so the search can be routed
    // through the governed facade. A filter no longer drops mode/ef_search:
    // `gated_search` resolves them onto the filtered-quality leaf, `ef`
    // winning over `mode` the way `QuerySearchOptions::resolved_quality` does.
    let filter = match req.filter {
        Some(ref filter_json) => Some(parse_filter_or_400(filter_json, &state.onboarding_metrics)?),
        None => None,
    };

    // Route the read through the control-plane gate (CORE-1/CORE-2) instead of
    // the detached collection handle. With no observer registered this is a
    // single `Option` check followed by the same leaf search (zero overhead);
    // when a governance observer is present, RBAC / tenant / scope apply and a
    // denied read is refused and audited. The open-core server has no per-request
    // principal, so principal/tenant are `None` and the observer decides.
    let read = velesdb_core::GatedRead::Dense {
        query: &req.vector,
        k: req.top_k,
        ef: req.ef_search,
        quality: quality_mode,
        filter: filter.as_ref(),
    };
    state
        .db
        .gated_search_outcome(name, None, None, read)
        .map_err(|refusal| read_refused(&refusal))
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

/// Returns `true` when `req` carries any sparse query payload.
fn has_sparse_input(req: &SearchRequest) -> bool {
    req.sparse_vector.is_some() || req.sparse_vectors.as_ref().is_some_and(|m| !m.is_empty())
}

/// Whether an ids-only request can take the `search_ids` fast path.
///
/// Eligible requests are plain dense kNN — no filter, sparse payload,
/// `ef_search` override, or quality `mode` — i.e. exactly the inputs that
/// reach `collection.search()` in [`execute_dense_search`]. Both `search` and
/// `search_ids` run the same HNSW traversal, so the fast path returns an
/// identical id/score ranking; any other shape falls back to the generic
/// pipeline to stay correct. A request carrying a `mode` always falls back,
/// as this path has no quality dispatch of its own; the handler has already
/// refused a `mode` it cannot parse (#2267).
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
    name: &str,
    collection: &VectorCollection,
    req: &SearchRequest,
) -> Result<velesdb_core::Result<Vec<velesdb_core::SearchResult>>, axum::response::Response> {
    let expected_dimension = collection.config().dimension;
    if let Err(error) = validate_query_dimension(state, name, expected_dimension, &req.vector) {
        return Err((StatusCode::BAD_REQUEST, Json(error)).into_response());
    }
    // Gate and report the read (CORE-2). The ids fast path is only taken for
    // filter-free dense requests, so a scope decision fails closed rather than
    // silently running unscoped.
    state
        .db
        .run_gated_read(
            name,
            velesdb_core::observer::QueryOperationKind::VectorSearch,
            None,
            None,
            |scope| match scope {
                None => collection
                    .search_ids(&req.vector, req.top_k)
                    .map(|scored| id_score_results(scored.into_iter().map(|s| (s.id, s.score)))),
                Some(_) => Err(scope_unsupported("the ids fast path")),
            },
        )
        .map_err(|refusal| read_refused(&refusal))
}

/// Search mode classification used by [`execute_search_request`] to
/// dispatch to the appropriate search backend.
///
/// The variants enumerate the three legitimate combinations of
/// dense and sparse query payloads on a `SearchRequest`:
/// - `Hybrid` : both a dense vector and a sparse vector are present.
/// - `DenseOnly` : only a dense vector is present.
/// - `SparseOnly` : only a sparse vector is present.
///
/// The "neither" case is rejected upfront with a 400 Bad Request,
/// so the enum does not carry a fallback variant.
///
/// # Exhaustiveness guarantee
///
/// Both [`SearchMode::classify`] and the `match` dispatch in
/// [`execute_search_request`] are exhaustive over this enum. Adding
/// a new search mode (e.g. a future `HybridLexical` combining
/// dense + BM25 + sparse) will trigger a compile error at both
/// sites instead of silently falling through to the legacy
/// dense-only code path — this is the audit A P1 finding S2-NEW-08
/// that motivated the refactor from the previous if-let chain.
enum SearchMode<'a> {
    /// Both dense and sparse vectors are present — route to the
    /// hybrid fusion backend.
    Hybrid {
        sparse: &'a velesdb_core::index::sparse::SparseVector,
    },
    /// Only a dense vector is present.
    DenseOnly,
    /// Only a sparse vector is present.
    SparseOnly {
        sparse: &'a velesdb_core::index::sparse::SparseVector,
    },
}

impl<'a> SearchMode<'a> {
    /// Classify a request by its dense/sparse payload presence.
    ///
    /// Returns a 400 Bad Request when neither is provided — the
    /// only invalid state. All three legitimate combinations map
    /// to a corresponding [`SearchMode`] variant.
    #[allow(clippy::result_large_err)]
    fn classify(
        has_dense: bool,
        sparse: Option<&'a velesdb_core::index::sparse::SparseVector>,
    ) -> Result<Self, axum::response::Response> {
        match (has_dense, sparse) {
            (true, Some(s)) => Ok(Self::Hybrid { sparse: s }),
            (true, None) => Ok(Self::DenseOnly),
            (false, Some(s)) => Ok(Self::SparseOnly { sparse: s }),
            (false, None) => Err((
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: "Either 'vector' or 'sparse_vector' must be provided".to_string(),
                    code: None,
                }),
            )
                .into_response()),
        }
    }
}

/// Runs the full search pipeline (dense, sparse, or hybrid) based on
/// `SearchRequest` fields. Returns search results or an error response.
/// `quality_mode` is the request's `mode`, which the handler parsed with
/// [`parse_mode_or_400`] before the circuit breaker could count a bad one as
/// the collection's failure (#2267).
#[allow(clippy::result_large_err)]
pub(crate) fn execute_search_request(
    state: &AppState,
    name: &str,
    collection: &VectorCollection,
    req: &mut SearchRequest,
    quality_mode: Option<velesdb_core::SearchQuality>,
) -> Result<velesdb_core::Result<Vec<velesdb_core::SearchResult>>, axum::response::Response> {
    let sparse_vec = resolve_sparse_input(req)?;
    let has_dense = !req.vector.is_empty();

    let index_name = req
        .sparse_index
        .as_deref()
        .unwrap_or(DEFAULT_SPARSE_INDEX_NAME);

    match SearchMode::classify(has_dense, sparse_vec.as_ref())? {
        SearchMode::Hybrid { sparse } => {
            execute_hybrid_sparse(state, name, collection, req, sparse, index_name)
        }
        SearchMode::DenseOnly => execute_dense_search(state, name, collection, req, quality_mode),
        SearchMode::SparseOnly { sparse } => {
            execute_sparse_search(state, name, collection, req, sparse, index_name)
        }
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
    name: &str,
    collection: &VectorCollection,
    req: &SearchRequest,
    sparse_query: &velesdb_core::index::sparse::SparseVector,
    index_name: &str,
) -> Result<velesdb_core::Result<Vec<velesdb_core::SearchResult>>, axum::response::Response> {
    let filter = match req.filter {
        Some(ref filter_json) => Some(parse_filter_or_400(filter_json, &state.onboarding_metrics)?),
        None => None,
    };
    state
        .db
        .run_gated_read(
            name,
            velesdb_core::observer::QueryOperationKind::VectorSearch,
            None,
            None,
            |scope| match and_scope(filter, scope) {
                Some(filter) => collection.sparse_search_with_filter(
                    sparse_query,
                    req.top_k,
                    index_name,
                    &filter,
                ),
                None => collection.sparse_search(sparse_query, req.top_k, index_name),
            },
        )
        .map_err(|refusal| read_refused(&refusal))
}

/// Hybrid dense+sparse search path with dimension validation and fusion.
#[allow(clippy::result_large_err)]
fn execute_hybrid_sparse(
    state: &AppState,
    name: &str,
    collection: &VectorCollection,
    req: &SearchRequest,
    sparse_query: &velesdb_core::index::sparse::SparseVector,
    index_name: &str,
) -> Result<velesdb_core::Result<Vec<velesdb_core::SearchResult>>, axum::response::Response> {
    let expected_dimension = collection.config().dimension;
    if let Err(error) = validate_query_dimension(state, name, expected_dimension, &req.vector) {
        return Err((StatusCode::BAD_REQUEST, Json(error)).into_response());
    }
    let strategy = parse_fusion_strategy(req.fusion.as_ref())?;
    // The request's metadata filter applies to BOTH branches (dense pre-filter
    // + sparse post-filter) inside core; it was previously never read on this
    // path, silently returning unfiltered hybrid results.
    let filter = match req.filter {
        Some(ref filter_json) => Some(parse_filter_or_400(filter_json, &state.onboarding_metrics)?),
        None => None,
    };
    // Gate and report the read (CORE-2): the gate is consulted without a
    // filter leaf, so a scope decision still fails closed rather than running
    // under-scoped.
    state
        .db
        .run_gated_read(
            name,
            velesdb_core::observer::QueryOperationKind::HybridSearch,
            None,
            None,
            |scope| match scope {
                None => collection.hybrid_sparse_search_filtered(
                    &req.vector,
                    sparse_query,
                    req.top_k,
                    index_name,
                    &strategy,
                    filter.as_ref(),
                ),
                Some(_) => Err(scope_unsupported("hybrid dense+sparse search")),
            },
        )
        .map_err(|refusal| read_refused(&refusal))
}

// Async worker wrappers (TimeoutElapsed, run_search_with_optional_timeout,
// run_blocking_search) extracted to workers.rs — Extract Module (Fowler).

#[cfg(test)]
#[path = "parse_fusion_strategy_tests.rs"]
mod parse_fusion_strategy_tests;
