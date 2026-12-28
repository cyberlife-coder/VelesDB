//! Shared handler helpers to reduce duplication across endpoint modules.

use std::sync::Arc;

use axum::{http::StatusCode, response::IntoResponse, Json};
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::ReadGrant;

use crate::types::ErrorResponse;
use crate::AppState;

/// Build an error response with the given status code and message.
///
/// Sets `code` to `None` — use [`core_error_response`] when a
/// `velesdb_core::Error` is available to propagate its VELES-XXX code.
pub(crate) fn error_response(status: StatusCode, message: String) -> axum::response::Response {
    (
        status,
        Json(ErrorResponse {
            error: message,
            code: None,
        }),
    )
        .into_response()
}

/// The error a blocking worker that panicked or was cancelled reports: an
/// engine fault ([`velesdb_core::Error::Internal`], `VELES-013`, `500`), never
/// the request's.
pub(crate) fn worker_failure(task: &str, join_err: &tokio::task::JoinError) -> velesdb_core::Error {
    velesdb_core::Error::Internal(format!("{task} worker failed: {join_err}"))
}

/// Runs a synchronous, potentially lock-taking or fsync-bearing core call on
/// the blocking pool so it cannot starve the async runtime workers.
///
/// Mirrors the established discipline in `points::upsert_points` and
/// `search::workers`: the closure is moved onto `tokio::task::spawn_blocking`
/// and a panic or cancellation of the blocking task is answered as the
/// engine fault it is ([`worker_failure`]).
pub(crate) async fn run_blocking<T, F>(work: F) -> Result<T, axum::response::Response>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| auto_core_error_response(&worker_failure("blocking", &e)))
}

/// Same as [`run_blocking`] but for handlers whose error type is the
/// `(StatusCode, Json<ErrorResponse>)` tuple used by the graph endpoints.
pub(crate) async fn run_blocking_typed<T, F>(
    work: F,
) -> Result<T, (StatusCode, Json<ErrorResponse>)>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| core_error_body(&worker_failure("blocking", &e)))
}

/// Asks the read gate for a read of the collection `name`: the first thing a
/// read route does once its body is read. What it answers of the collection —
/// that it exists, its dimension, its rate limit — it answers to a caller the
/// gate admitted, so a denied one is told the same thing whatever it names.
///
/// The gate runs on the blocking pool: an observer may take locks or write
/// its audit log. Without an observer there is nothing to wait for.
///
/// # Errors
///
/// The gate's denial, or the observer's own failure.
pub(crate) async fn admit_read(
    state: &Arc<AppState>,
    name: &str,
    operation: QueryOperationKind,
) -> velesdb_core::Result<ReadGrant> {
    if !state.db.has_observer() {
        return state.db.admit_read(name, operation, None, None);
    }
    let (state, name) = (Arc::clone(state), name.to_string());
    tokio::task::spawn_blocking(move || state.db.admit_read(&name, operation, None, None))
        .await
        .unwrap_or_else(|e| Err(worker_failure("read gate", &e)))
}

/// [`admit_read`] for a route that cannot narrow what it reads (the graph
/// endpoints, a collection's metadata): a read allowed only within a scope is
/// refused (`VELES-009`), never run unscoped. `what` names the read.
///
/// # Errors
///
/// The gate's denial, or [`velesdb_core::Error::Config`] for a scope.
pub(crate) async fn authorize_unscoped_read(
    state: &Arc<AppState>,
    name: &str,
    operation: QueryOperationKind,
    what: &str,
) -> velesdb_core::Result<()> {
    let grant = admit_read(state, name, operation).await?;
    grant.unscoped(what).map(drop)
}

/// AND-composes the caller's filter with the read gate's scope filter, so the
/// scope can only narrow what the caller asked for.
pub(crate) fn and_scope(
    caller: Option<velesdb_core::Filter>,
    scope: Option<velesdb_core::Filter>,
) -> Option<velesdb_core::Filter> {
    match (caller, scope) {
        (Some(caller), Some(scope)) => Some(velesdb_core::Filter::new(
            velesdb_core::Condition::and(vec![caller.condition, scope.condition]),
        )),
        (caller, scope) => caller.or(scope),
    }
}

/// Build an error response from a [`velesdb_core::Error`], including the
/// VELES-XXX code in the JSON body.
///
/// Prefer [`auto_core_error_response`] which derives the HTTP status
/// automatically from the error variant.
pub(crate) fn core_error_response(
    status: StatusCode,
    error: &velesdb_core::Error,
) -> axum::response::Response {
    (
        status,
        Json(ErrorResponse {
            error: error.to_string(),
            code: Some(error.code().to_string()),
        }),
    )
        .into_response()
}

/// Derive the canonical HTTP status code from a [`velesdb_core::Error`].
///
/// Centralizes the error→status mapping so that every handler returns
/// consistent HTTP codes for the same error variant. Which errors are the
/// client's is not decided here but by core's
/// [`velesdb_core::Error::is_caller_error`], the same classification the
/// circuit breaker counts by, so a `4xx` answer and "does not open the
/// breaker" cannot drift apart.
pub(crate) fn http_status_for_error(e: &velesdb_core::Error) -> StatusCode {
    if let Some(status) = guard_rail_status_of_the_client(e) {
        return status;
    }
    if let Some(&(_, status)) = STATUS_BY_CODE.iter().find(|(code, _)| *code == e.code()) {
        return status;
    }
    // 400 Bad Request — every other client error, a depth, cardinality or
    // capacity ceiling the request crossed included
    if e.is_caller_error() {
        return StatusCode::BAD_REQUEST;
    }
    // 503 Service Unavailable — a locked database, an open breaker, and load
    // the engine could not carry (the server's own time limit, the memory
    // budget); 500 Internal Server Error — everything else
    if matches!(
        e,
        velesdb_core::Error::DatabaseLocked(_) | velesdb_core::Error::GuardRail { .. }
    ) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

/// The errors whose status their code says alone, by `VELES-XXX` code.
const STATUS_BY_CODE: &[(&str, StatusCode)] = &[
    // 404 Not Found: a collection, a point, an edge, a node
    ("VELES-002", StatusCode::NOT_FOUND),
    ("VELES-003", StatusCode::NOT_FOUND),
    ("VELES-020", StatusCode::NOT_FOUND),
    ("VELES-022", StatusCode::NOT_FOUND),
    // 409 Conflict: a collection or an edge that exists, a collection that
    // cannot be opened, a handle whose collection was dropped
    ("VELES-001", StatusCode::CONFLICT),
    ("VELES-019", StatusCode::CONFLICT),
    ("VELES-039", StatusCode::CONFLICT),
    ("VELES-040", StatusCode::CONFLICT),
    // 403 Forbidden: the database's observer policy turned the request down
    ("VELES-037", StatusCode::FORBIDDEN),
];

/// The status of a guard rail the client ran into: 408 Request Timeout for
/// the request's own time budget, 429 Too Many Requests for its rate limit.
fn guard_rail_status_of_the_client(e: &velesdb_core::Error) -> Option<StatusCode> {
    use velesdb_core::{Error, GuardRailKind, TimeoutBudget};
    match e {
        Error::GuardRail {
            kind: GuardRailKind::Timeout(TimeoutBudget::Client),
            ..
        } => Some(StatusCode::REQUEST_TIMEOUT),
        Error::GuardRail {
            kind: GuardRailKind::RateLimit,
            ..
        } => Some(StatusCode::TOO_MANY_REQUESTS),
        _ => None,
    }
}

/// The canonical answer to a [`velesdb_core::Error`]: its status
/// ([`http_status_for_error`]) and its message and `VELES-XXX` code — as the
/// `(StatusCode, Json<ErrorResponse>)` tuple the graph endpoints return.
pub(crate) fn core_error_body(error: &velesdb_core::Error) -> (StatusCode, Json<ErrorResponse>) {
    (
        http_status_for_error(error),
        Json(ErrorResponse {
            error: error.to_string(),
            code: Some(error.code().to_string()),
        }),
    )
}

/// The answer of both routes that remove an edge: `404` (`VELES-020`) only
/// for an edge that is not there, the status of its error for a removal that
/// failed. The message names the collection.
///
/// # Errors
///
/// Every outcome but a removal.
pub(crate) fn edge_removal_answer(
    removed: velesdb_core::Result<bool>,
    edge_id: u64,
    collection: &str,
) -> Result<StatusCode, (StatusCode, Json<ErrorResponse>)> {
    let error = match removed {
        Ok(true) => return Ok(StatusCode::NO_CONTENT),
        Ok(false) => velesdb_core::Error::EdgeNotFound(edge_id),
        Err(error) => error,
    };
    let (status, Json(mut body)) = core_error_body(&error);
    body.error = format!("{} in collection '{collection}'", body.error);
    Err((status, Json(body)))
}

/// Build an error response from a [`velesdb_core::Error`], automatically
/// deriving the HTTP status code from the error variant.
pub(crate) fn auto_core_error_response(error: &velesdb_core::Error) -> axum::response::Response {
    core_error_body(error).into_response()
}

/// Look up a type-erased collection by name, returning a 404 response on miss.
///
/// Emits `VELES-002 CollectionNotFound` via [`core_error_response`] so that
/// SDK clients (TS, Python, …) can surface a typed
/// `CollectionNotFoundError` via `instanceof`. Fixes PR #586 Devin
/// finding #1: the prior `error_response` call set `code: None`, which
/// serde skipped from the JSON body. Clients then fell back to a
/// status-derived `'NOT_FOUND'` string and could not discriminate
/// collection-not-found from point/edge/node-not-found.
#[allow(clippy::result_large_err)]
pub(crate) fn get_collection_or_404(
    state: &AppState,
    name: &str,
) -> Result<velesdb_core::AnyCollection, axum::response::Response> {
    state.db.get_any_collection(name).ok_or_else(|| {
        core_error_response(
            StatusCode::NOT_FOUND,
            &velesdb_core::Error::CollectionNotFound(name.to_string()),
        )
    })
}

/// Look up a vector collection by name, returning a 404 response on miss.
///
/// Emits `VELES-002 CollectionNotFound` (same typed-error rationale as
/// [`get_collection_or_404`]). The "or is not a vector collection"
/// disambiguation lives in the response body message — the code field
/// stays VELES-002 so typed-error clients can still narrow on
/// `CollectionNotFoundError`.
#[allow(clippy::result_large_err)]
pub(crate) fn get_vector_collection_or_404(
    state: &AppState,
    name: &str,
) -> Result<velesdb_core::collection::VectorCollection, axum::response::Response> {
    state.db.get_vector_collection(name).ok_or_else(|| {
        core_error_response(
            StatusCode::NOT_FOUND,
            &velesdb_core::Error::CollectionNotFound(name.to_string()),
        )
    })
}

/// Extract client identifier from request headers.
///
/// Falls back to `"anonymous"` if no `X-Client-Id` header is present.
pub(crate) fn extract_client_id(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("x-client-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("anonymous")
        .to_string()
}

/// Logs a completed request's wall-clock time at `DEBUG` level and records
/// it in the Prometheus query-duration histogram.
///
/// The `DatabaseObserver` hears of the read from core itself
/// (`Database::run_gated_read`, `execute_aggregate`), timed over the read;
/// this measures the whole request.
pub(crate) fn record_query_timing(
    state: &AppState,
    collection_name: &str,
    elapsed: std::time::Duration,
) {
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    tracing::debug!(collection = collection_name, elapsed_ms, "query completed");
    state
        .query_duration_histogram
        .observe(elapsed.as_secs_f64());
}

/// Apply guardrails pre-check (rate limiting + circuit breaker).
///
/// Returns `Err` with a 429 response on rate limit exceeded, or a 503
/// response when the circuit breaker is open.
#[allow(clippy::result_large_err)]
pub(crate) fn apply_pre_check(
    guard_rails: &velesdb_core::guardrails::GuardRails,
    client_id: &str,
) -> Result<(), axum::response::Response> {
    if let Err(violation) = guard_rails.pre_check(client_id) {
        let (status, msg) = match &violation {
            velesdb_core::guardrails::GuardRailViolation::RateLimitExceeded { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                format!("Rate limit exceeded for client '{client_id}'"),
            ),
            velesdb_core::guardrails::GuardRailViolation::CircuitOpen { .. } => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Circuit breaker is open — too many recent failures".to_string(),
            ),
            other => (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("Guard rail violation: {other}"),
            ),
        };
        return Err((
            status,
            Json(ErrorResponse {
                error: msg,
                // The code core gives a guard-rail violation (`VELES-027`),
                // read from core so SDK clients discriminate rate-limit /
                // circuit-breaker rejections by the code the engine uses.
                code: Some(velesdb_core::Error::from(violation).code().to_string()),
            }),
        )
            .into_response());
    }
    Ok(())
}

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod tests;
