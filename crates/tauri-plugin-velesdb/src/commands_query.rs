//! `VelesQL` query Tauri command extracted from `commands.rs` (EPIC-031 US-012).
//!
//! Contains the `query` and `read_query` commands and their
//! dispatch/aggregation helpers.
#![allow(clippy::missing_errors_doc)]

use crate::error::{CommandError, Error};
use crate::state::VelesDbState;
use crate::types::{HybridResult, QueryRequest, QueryResponse};
use tauri::{command, AppHandle, Runtime, State};

/// Executes a `VelesQL` query (EPIC-031 US-012).
///
/// Supports SELECT-style and MATCH-style `VelesQL` queries with vector
/// similarity search, routed by core (`Database::execute_statement`): an
/// aggregation (GROUP BY, COUNT, etc.) returns one row per group, its object
/// in `column_data`; every other statement returns its rows. Returns results
/// in `HybridResult` format.
#[command]
pub async fn query<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: QueryRequest,
) -> std::result::Result<QueryResponse, CommandError> {
    let start = std::time::Instant::now();

    // Parse the VelesQL query
    let parsed = velesdb_core::velesql::Parser::parse(&request.query)
        .map_err(|e| Error::Database(e.into()))?;

    let results = dispatch_tauri_query(&state, parsed, request).await?;

    Ok(QueryResponse {
        results,
        timing_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Executes a `VelesQL` statement that changes nothing — a SELECT, MATCH,
/// `SELECT EDGES`, `SHOW`, `DESCRIBE` or `EXPLAIN` — and refuses every other
/// one before it runs.
///
/// The command a read-only webview is granted: `query` runs DDL and DML as
/// well, so a `velesdb:read-only` window holding it could `DROP COLLECTION`.
#[command]
pub async fn read_query<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: QueryRequest,
) -> std::result::Result<QueryResponse, CommandError> {
    let start = std::time::Instant::now();
    let parsed = velesdb_core::velesql::Parser::parse(&request.query)
        .map_err(|e| Error::Database(e.into()))?;
    ensure_read_only(&parsed)?;
    let results = dispatch_tauri_query(&state, parsed, request).await?;
    Ok(QueryResponse {
        results,
        timing_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Refuses a statement that would change the database. Core decides which
/// statements those are ([`velesdb_core::velesql::ensure_read_only`], the
/// rule every read-only surface shares); the message names this plugin's own
/// two commands.
pub(crate) fn ensure_read_only(query: &velesdb_core::velesql::Query) -> crate::error::Result<()> {
    velesdb_core::velesql::ensure_read_only(query).map_err(|_| {
        Error::Database(velesdb_core::Error::Query(
            "read_query runs only statements that change nothing (SELECT, MATCH, SELECT EDGES, \
             SHOW, DESCRIBE, EXPLAIN); use query for DDL and DML"
                .to_string(),
        ))
    })
}

/// Runs a tauri query by core's routing ([`Database::execute_statement`], the
/// rule every surface routes a statement by): an aggregation through the
/// database's aggregate engine — never a collection handle, so the
/// observer's read gate refuses or narrows it — and every other statement
/// through `execute_query`.
///
/// [`Database::execute_statement`]: velesdb_core::Database::execute_statement
async fn dispatch_tauri_query(
    state: &VelesDbState,
    parsed: velesdb_core::velesql::Query,
    request: QueryRequest,
) -> std::result::Result<Vec<HybridResult>, CommandError> {
    // The request's `collection` fills `_collection` for a top-level MATCH
    // when the caller set none: core's one rule, shared with REST `/query`.
    let params = velesdb_core::velesql::with_collection_param(
        &parsed,
        &request.params,
        request.collection.as_deref(),
    )
    .into_owned();
    state
        .run_db(move |db| Ok(read_to_hybrid(db.execute_statement(&parsed, &params)?)))
        .await
        .map_err(CommandError::from)
}

/// The rows a read returned, as `HybridResult`s. An aggregation answers as
/// every binding answers it ([`velesdb_core::HandleRead::into_rows`]): one
/// row per group of a `GROUP BY`, else one row, each carrying its object in
/// `column_data`, with id `0` and score `0`.
pub(crate) fn read_to_hybrid(read: velesdb_core::HandleRead) -> Vec<HybridResult> {
    let aggregate = matches!(read, velesdb_core::HandleRead::Aggregate(_));
    read.into_rows()
        .into_iter()
        .map(|row| {
            if !aggregate {
                return search_result_to_hybrid(&row);
            }
            HybridResult {
                node_id: row.point.id,
                vector_score: None,
                graph_score: None,
                fused_score: row.score,
                bindings: None,
                column_data: row.point.payload,
            }
        })
        .collect()
}

/// Converts a `SearchResult` to a `HybridResult`.
///
/// `vector_score` and `graph_score` are the components of those names core
/// tagged the row with, `None` when absent: core tags `vector_score` on every
/// row a vector scored, so a metadata, BM25-only or depth-ranked row reports
/// none instead of repeating its final score. `fused_score` is that score.
pub(crate) fn search_result_to_hybrid(r: &velesdb_core::SearchResult) -> HybridResult {
    HybridResult {
        node_id: r.point.id,
        vector_score: r.component_score("vector_score"),
        graph_score: r.component_score("graph_score"),
        fused_score: r.score,
        bindings: r.point.payload.clone(),
        column_data: None,
    }
}

#[cfg(test)]
#[path = "commands_query_tests.rs"]
mod tests;
