//! EXPLAIN query handler and plan building logic.

use axum::{extract::State, response::IntoResponse, Json};
use std::sync::Arc;
use velesdb_core::velesql::QueryPlan;

use crate::types::{
    ActualStatsResponse, ExplainCost, ExplainFeatures, ExplainRequest, ExplainResponse,
    ExplainStep, NodeStatsResponse,
};
use crate::AppState;

use super::velesql_helpers::{
    parse_and_validate, velesql_collection_not_found, velesql_execution_error,
};
use velesdb_core::Error as CoreError;

/// Explain a VelesQL query, optionally executing it with instrumentation.
///
/// When `analyze` is false (default), returns the estimated plan only.
/// When `analyze` is true, executes the query and returns actual statistics.
///
/// A read is planned: a SELECT, a MATCH, a SELECT EDGES, or the read an
/// `EXPLAIN` statement carries. A write is refused (`422`), with `analyze`
/// too, so it never runs; so are `DESCRIBE` and `SHOW`, which have nothing
/// to plan.
// What is planned is core's to decide (`velesql::planned_statement`).
#[utoipa::path(
    post,
    path = "/query/explain",
    tag = "query",
    request_body = ExplainRequest,
    responses(
        (status = 200, description = "Query plan", body = ExplainResponse),
        (status = 500, description = "An engine fault during execution (storage, I/O, internal)", body = crate::types::VelesqlErrorResponse),
        (status = 503, description = "The circuit breaker is open, the database is locked, or a guard rail the engine could not carry (the server's time limit, the memory budget) stopped the statement", body = crate::types::VelesqlErrorResponse),
        (status = 400, description = "Query syntax error", body = crate::types::QueryErrorResponse),
        (status = 422, description = "Query validation/execution error, or a `$name` parameter unbound or of the wrong type (`VELESQL_PARAMETER_ERROR`)", body = crate::types::VelesqlErrorResponse),
        (status = 404, description = "Collection not found", body = crate::types::VelesqlErrorResponse)
    )
)]
pub async fn explain(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExplainRequest>,
) -> impl IntoResponse {
    let parsed = match parse_and_validate(&req.query) {
        Ok(q) => q,
        Err(resp) => return resp,
    };

    // Plan building and (with `analyze`) query execution call synchronous
    // core code that can take locks — run them on the blocking pool so the
    // async workers stay responsive.
    let state_clone = Arc::clone(&state);
    crate::handlers::helpers::run_blocking(move || explain_parsed(&state_clone, &req, &parsed))
        .await
        .unwrap_or_else(|resp| resp)
}

/// Synchronous post-parse body of [`explain`]. Runs on the blocking pool.
fn explain_parsed(
    state: &AppState,
    req: &ExplainRequest,
    parsed: &velesdb_core::velesql::Query,
) -> axum::response::Response {
    if req.analyze {
        return explain_with_analyze(state, req, parsed);
    }

    explain_plan_only(state, req, parsed)
}

/// The query-type label and the collection the plan reads first, shared by
/// the plan-only and ANALYZE paths, as core answers them: the statement core
/// plans ([`velesdb_core::velesql::planned_statement`] — the read an
/// `EXPLAIN` statement carries) and the collection it targets
/// ([`velesdb_core::velesql::collection_target`] — its `FROM`, a `MATCH`
/// addressed by `_collection`), or the collection `SELECT EDGES` lists. A
/// `MATCH` that names no target is planned with no collection (`""`).
/// Called once core has planned the statement; an error core answers here
/// is answered as the plan's own.
fn plan_subject(
    parsed: &velesdb_core::velesql::Query,
    params: &std::collections::HashMap<String, serde_json::Value>,
) -> std::result::Result<(&'static str, String), Box<axum::response::Response>> {
    let explain_error = |e: &CoreError| {
        Box::new(velesql_execution_error(
            e,
            "VELESQL_EXPLAIN_ERROR",
            "The read gate refused the plan or the query failed plan-time checks",
        ))
    };
    let planned =
        velesdb_core::velesql::planned_statement(parsed).map_err(|e| explain_error(&e))?;
    let query_type = if planned.is_match_query() {
        "MATCH"
    } else {
        "SELECT"
    };
    let collection = match &planned.dml {
        Some(velesdb_core::velesql::DmlStatement::SelectEdges(edges)) => {
            Some(edges.collection.as_str())
        }
        _ => velesdb_core::velesql::collection_target(planned, params)
            .map_err(|e| explain_error(&e))?,
    };
    Ok((
        query_type,
        collection.map_or_else(String::new, str::to_string),
    ))
}

/// Build an EXPLAIN-only response (no execution).
fn explain_plan_only(
    state: &AppState,
    req: &ExplainRequest,
    parsed: &velesdb_core::velesql::Query,
) -> axum::response::Response {
    // Single-sourced from core: the plan steps come from the canonical
    // `QueryPlan`, not a server-side AST reconstruction, and the features /
    // estimated-cost sections derive from that same plan — nothing is
    // re-derived from the AST server-side (#2678).
    let plan = match run_plan_query(state, parsed, &req.params) {
        Ok(plan) => plan,
        Err(resp) => return *resp,
    };
    let (query_type, collection) = match plan_subject(parsed, &req.params) {
        Ok(subject) => subject,
        Err(resp) => return *resp,
    };

    Json(ExplainResponse {
        query: req.query.clone(),
        query_type: query_type.to_string(),
        collection,
        plan: core_plan_steps(&plan),
        estimated_cost: ExplainCost::from_plan(&plan),
        features: ExplainFeatures::from_plan(&plan),
        cache_hit: plan.cache_hit,
        plan_reuse_count: plan.plan_reuse_count,
        estimated_cost_ms: None,
        actual_time_ms: None,
        actual_stats: None,
        node_stats: None,
    })
    .into_response()
}

/// Runs the core `explain_query_with_params` call, mapping core errors to the
/// matching HTTP responses.
///
/// Core runs the read gate with the query's own operation kind — a denial or
/// an unnarrowable scope is an error it returns, and it is surfaced as one: a
/// failure folded into a plan payload would answer HTTP 200 for a plan the
/// caller was refused (#2587). The request's params go through so a `MATCH`
/// whose target rides in `_collection` is gated on the collection it actually
/// traverses (#2598). Core names a missing collection after that gate, so a
/// refused caller is not told which collections exist.
fn run_plan_query(
    state: &AppState,
    parsed: &velesdb_core::velesql::Query,
    params: &std::collections::HashMap<String, serde_json::Value>,
) -> std::result::Result<QueryPlan, Box<axum::response::Response>> {
    match state.db.explain_query_with_params(parsed, params) {
        Ok(plan) => Ok(plan),
        Err(CoreError::CollectionNotFound(name)) => {
            Err(Box::new(velesql_collection_not_found(&name)))
        }
        Err(e) => Err(Box::new(velesql_execution_error(
            &e,
            "VELESQL_EXPLAIN_ERROR",
            "The read gate refused the plan or the query failed plan-time checks",
        ))),
    }
}

/// Build an EXPLAIN ANALYZE response (with execution and actual stats).
fn explain_with_analyze(
    state: &AppState,
    req: &ExplainRequest,
    parsed: &velesdb_core::velesql::Query,
) -> axum::response::Response {
    let output = match run_analyze_query(state, parsed, &req.params) {
        Ok(o) => o,
        Err(resp) => return *resp,
    };
    let (query_type, collection) = match plan_subject(parsed, &req.params) {
        Ok(subject) => subject,
        Err(resp) => return *resp,
    };

    // Single-sourced from core: steps, features and cost all derive from
    // the executed plan (#2678).
    let plan = core_plan_steps(&output.plan);
    let features = ExplainFeatures::from_plan(&output.plan);
    let estimated_cost = ExplainCost::from_plan(&output.plan);

    let (actual_stats_resp, actual_time, node_stats_resp) = extract_analyze_stats(&output);

    Json(ExplainResponse {
        query: req.query.clone(),
        query_type: query_type.to_string(),
        collection,
        plan,
        estimated_cost,
        features,
        cache_hit: output.plan.cache_hit,
        plan_reuse_count: output.plan.plan_reuse_count,
        estimated_cost_ms: Some(output.plan.estimated_cost_ms),
        actual_time_ms: actual_time,
        actual_stats: actual_stats_resp,
        node_stats: node_stats_resp,
    })
    .into_response()
}

/// Runs the core `explain_analyze_query` call, mapping core errors to the
/// matching HTTP responses. Returns `Ok(output)` on success or `Err(response)`
/// with the error already rendered.
fn run_analyze_query(
    state: &AppState,
    parsed: &velesdb_core::velesql::Query,
    params: &std::collections::HashMap<String, serde_json::Value>,
) -> std::result::Result<velesdb_core::velesql::ExplainOutput, Box<axum::response::Response>> {
    match state.db.explain_analyze_query(parsed, params) {
        Ok(o) => Ok(o),
        Err(CoreError::CollectionNotFound(name)) => {
            Err(Box::new(velesql_collection_not_found(&name)))
        }
        Err(e) => Err(Box::new(velesql_execution_error(
            &e,
            "VELESQL_EXPLAIN_ANALYZE_ERROR",
            "Validate query semantics and parameter types against the target collection",
        ))),
    }
}

/// Splits the optional `actual_stats` + `node_stats` of an EXPLAIN ANALYZE
/// output into the three response-side options consumed by
/// [`ExplainResponse`].
fn extract_analyze_stats(
    output: &velesdb_core::velesql::ExplainOutput,
) -> (
    Option<ActualStatsResponse>,
    Option<f64>,
    Option<Vec<NodeStatsResponse>>,
) {
    let Some(ref stats) = output.actual_stats else {
        return (None, None, None);
    };
    let ns: Vec<NodeStatsResponse> = output
        .node_stats
        .iter()
        .map(NodeStatsResponse::from)
        .collect();
    (
        Some(ActualStatsResponse::from(stats)),
        Some(stats.actual_time_ms),
        Some(ns),
    )
}

/// Maps a core [`QueryPlan`] into the REST [`ExplainStep`] list.
///
/// The plan steps are single-sourced from `velesdb-core` (`to_plan_steps`),
/// so the server no longer reconstructs them from the parsed AST.
fn core_plan_steps(plan: &QueryPlan) -> Vec<ExplainStep> {
    plan.to_plan_steps().iter().map(ExplainStep::from).collect()
}

#[cfg(test)]
#[path = "explain_subject_tests.rs"]
mod subject_tests;
