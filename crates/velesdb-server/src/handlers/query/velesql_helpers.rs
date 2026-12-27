//! Shared VelesQL helpers for parse, validate, and error formatting.

use axum::{http::StatusCode, response::IntoResponse, Json};
use velesdb_core::velesql;

use crate::handlers::error_hint::{statement_hint, StatementKind};
use crate::types::{
    QueryErrorDetail, QueryErrorResponse, VelesqlErrorDetail, VelesqlErrorResponse,
};

/// Parse a VelesQL query string, returning an error response on failure.
///
/// Parsing alone: the database validates every statement it runs or plans,
/// and [`velesql_execution_error`] answers its refusal.
#[allow(clippy::result_large_err)]
pub(crate) fn parse_statement(query_str: &str) -> Result<velesql::Query, axum::response::Response> {
    velesql::Parser::parse(query_str).map_err(|e| velesql_parse_error(&e))
}

/// Build a VelesQL parse error response from a `ParseError`.
pub(crate) fn velesql_parse_error(e: &velesql::ParseError) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(QueryErrorResponse {
            error: QueryErrorDetail {
                error_type: format!("{:?}", e.kind),
                message: e.message.clone(),
                position: e.position,
                query: e.fragment.clone(),
            },
        }),
    )
        .into_response()
}

/// Build a structured VelesQL error response.
pub(crate) fn velesql_error(
    status: StatusCode,
    code: &str,
    message: &str,
    hint: &str,
    details: Option<serde_json::Value>,
) -> axum::response::Response {
    (
        status,
        Json(VelesqlErrorResponse {
            error: VelesqlErrorDetail {
                code: code.to_string(),
                message: message.to_string(),
                hint: hint.to_string(),
                details,
            },
        }),
    )
        .into_response()
}

/// The status `/query` answers a statement that failed during execution
/// with: `422` for the client's errors, as the VelesQL contract has it, and
/// the canonical status of the engine's (`5xx`, from
/// [`http_status_for_error`](crate::handlers::helpers::http_status_for_error)),
/// so a storage fault or an internal error is no longer reported as the
/// client's. Which errors are the client's is core's
/// [`velesdb_core::Error::is_caller_error`].
///
/// An observer refusal is the exception: a caller error, but not a fault in
/// the statement, so it answers `403` as on every other endpoint.
pub(crate) fn velesql_execution_status(error: &velesdb_core::Error) -> StatusCode {
    if matches!(error, velesdb_core::Error::AccessDenied(_)) {
        StatusCode::FORBIDDEN
    } else if error.is_caller_error() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        crate::handlers::helpers::http_status_for_error(error)
    }
}

/// Build the VelesQL error response for a statement that failed during
/// execution, taking the status from [`velesql_execution_status`] and keeping
/// the endpoint's `VELESQL_*` `code` — except for two errors every endpoint
/// answers alike, so a client tells them apart without reading the message:
/// a `$name` the caller did not bind, or bound to a value its position
/// cannot take ([`velesdb_core::Error::QueryParameter`], `VELES-038`), is
/// `VELESQL_PARAMETER_ERROR`, naming the parameter in `details`; a statement
/// the validator refuses ([`velesdb_core::Error::InvalidQuery`], `V0xx`) is
/// `VELESQL_VALIDATION_ERROR`, with the validator's message and remedy. The
/// hint is [`statement_hint`]'s: empty when the message says it all.
pub(crate) fn velesql_execution_error(
    error: &velesdb_core::Error,
    code: &str,
    kind: StatementKind,
) -> axum::response::Response {
    let hint = statement_hint(error, kind);
    if let velesdb_core::Error::QueryParameter { name, .. } = error {
        return velesql_error(
            velesql_execution_status(error),
            "VELESQL_PARAMETER_ERROR",
            &error.to_string(),
            hint,
            Some(serde_json::json!({ "parameter": name })),
        );
    }
    if let velesdb_core::Error::InvalidQuery(refusal) = error {
        return velesql_error(
            velesql_execution_status(error),
            "VELESQL_VALIDATION_ERROR",
            &refusal.to_string(),
            hint,
            None,
        );
    }
    velesql_error(
        velesql_execution_status(error),
        code,
        &error.to_string(),
        hint,
        None,
    )
}

/// Build a 404 "collection not found" VelesQL error response.
pub(crate) fn velesql_collection_not_found(name: &str) -> axum::response::Response {
    velesql_error(
        StatusCode::NOT_FOUND,
        "VELESQL_COLLECTION_NOT_FOUND",
        &format!("Collection '{}' not found", name),
        "Create the collection first or correct the collection name",
        Some(serde_json::json!({ "collection": name })),
    )
}
