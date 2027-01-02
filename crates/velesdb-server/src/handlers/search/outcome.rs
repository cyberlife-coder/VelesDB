//! How a search's outcome becomes a response and a circuit-breaker record.
//!
//! Every search error is answered with its canonical status
//! ([`http_status_for_error`]), which reads core's `Error::is_caller_error` —
//! the same classification the circuit breaker counts by — so a `4xx` answer
//! and "does not open the breaker" cannot drift apart. Four kinds of refusal
//! never reach the breaker: a request no search can run for (a bad body), a
//! read the access gate denied ([`read_refused`]), a search no worker took
//! ([`no_worker_response`]), and a timeout under the request's own budget
//! ([`search_timeout_response`]).

use axum::{
    response::{IntoResponse, Response},
    Json,
};
use velesdb_core::collection::VectorCollection;
use velesdb_core::error::TimeoutBudget;
use velesdb_core::QueryLimits;

use crate::handlers::error_hint::search_hint;
use crate::handlers::helpers::http_status_for_error;
use crate::types::{
    ErrorResponse, IdScoreResult, SearchIdsResponse, SearchResponse, SearchResultResponse,
};
use crate::AppState;

/// Convert a `Vec<SearchResult>` into a `SearchResponse`.
pub(crate) fn build_search_response(results: Vec<velesdb_core::SearchResult>) -> SearchResponse {
    SearchResponse {
        results: results
            .into_iter()
            .map(|r| SearchResultResponse {
                id: r.point.id,
                score: r.score,
                payload: r.point.payload,
            })
            .collect(),
    }
}

/// The error body of a failed search: the core error with its `VELES-XXX`
/// code, and a hint when the request can be fixed ([`search_hint`]).
pub(crate) fn actionable_search_error(error: &velesdb_core::Error) -> ErrorResponse {
    ErrorResponse {
        error: match search_hint(error) {
            Some(hint) => format!("{error}. Hint: {hint}."),
            None => error.to_string(),
        },
        code: Some(error.code().to_string()),
    }
}

/// The response for a failed search: the error's canonical status and its
/// actionable body.
pub(crate) fn search_error_response(error: &velesdb_core::Error) -> Response {
    (
        http_status_for_error(error),
        Json(actionable_search_error(error)),
    )
        .into_response()
}

/// The response for a read the control-plane gate refused (the observer's
/// `AccessDecision::Deny`, or its own failure): the denial error's canonical
/// status, the same on every search endpoint.
///
/// Returned on the `Err` side of the execute functions, which the handlers
/// never record with the circuit breaker: a denial is the policy's answer,
/// not a sign the collection is unhealthy, whatever error carries it.
pub(crate) fn read_refused(refusal: &velesdb_core::Error) -> Response {
    search_error_response(refusal)
}

/// The answer of a search, its rows with their payloads.
pub(super) fn answer_rows(state: &AppState, results: Vec<velesdb_core::SearchResult>) -> Response {
    record_if_empty(state, &results);
    Json(build_search_response(results)).into_response()
}

/// The answer of a search for ids and scores.
pub(super) fn answer_ids(state: &AppState, results: Vec<velesdb_core::SearchResult>) -> Response {
    record_if_empty(state, &results);
    let results = results.into_iter().map(|r| IdScoreResult {
        id: r.point.id,
        score: r.score,
    });
    Json(SearchIdsResponse {
        results: results.collect(),
    })
    .into_response()
}

/// Records a search that found nothing, a sign of a client set up wrong.
pub(super) fn record_if_empty(state: &AppState, results: &[velesdb_core::SearchResult]) {
    if results.is_empty() {
        state.onboarding_metrics.record_empty_search_results();
    }
}

/// Record circuit-breaker outcome based on a search result: a success, or a
/// failure counted only when the error says the engine is unhealthy
/// (`CircuitBreaker::record_error`) — a caller's error never opens the breaker.
pub(crate) fn record_circuit_breaker<T>(
    collection: &VectorCollection,
    result: &velesdb_core::Result<T>,
) {
    match result {
        Ok(_) => collection.guard_rails().circuit_breaker.record_success(),
        Err(e) => collection.guard_rails().circuit_breaker.record_error(e),
    }
}

/// Handles a search its timer stopped after `timer_ms`, a time given it under
/// `limits`.
///
/// Whose timeout it is comes from core's one classification,
/// [`QueryLimits::timeout_budget`],
/// the one `VelesQL` `WITH (timeout_ms)` uses: the client's when the search
/// had less time than the server's `timeout_ms` limit gives it (`408`, not
/// counted by the breaker), the engine's when it ran that long (`503`,
/// counted).
pub(crate) fn search_timeout_response(
    collection: &VectorCollection,
    limits: &QueryLimits,
    collection_name: &str,
    timer_ms: u64,
) -> Response {
    let budget = limits.timeout_budget(timer_ms);
    let whose = match budget {
        TimeoutBudget::Client => "what the request's 'timeout_ms' left it",
        _ => "the server's 'timeout_ms' limit",
    };
    let timeout = timeout(
        budget,
        format!(
            "Search on collection '{collection_name}' was stopped after {timer_ms}ms, {whose}. \
             The in-flight query may continue in the background until completion.",
        ),
    );
    collection
        .guard_rails()
        .circuit_breaker
        .record_error(&timeout);
    search_error_response(&timeout)
}

/// Answers a search that no worker had taken after `waited_ms`: `408` within
/// the request's own budget, `503` else. The server had no thread to spare,
/// which says nothing of the collection: its breaker hears nothing of it.
pub(super) fn no_worker_response(
    limits: &QueryLimits,
    collection_name: &str,
    waited_ms: u64,
) -> Response {
    let message = format!(
        "Search on collection '{collection_name}' was not begun within {waited_ms}ms: \
         the server is busy."
    );
    search_error_response(&timeout(limits.timeout_budget(waited_ms), message))
}

fn timeout(budget: TimeoutBudget, message: String) -> velesdb_core::Error {
    velesdb_core::Error::GuardRail {
        kind: velesdb_core::GuardRailKind::Timeout(budget),
        message,
    }
}

#[cfg(test)]
#[path = "timeout_response_tests.rs"]
mod timeout_response_tests;
