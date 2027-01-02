//! SSE streaming graph traversal handler (EPIC-058 US-003).
//!
//! Provides a Server-Sent Events endpoint for graph traversal results.
//!
//! The traversal runs to its end, on a blocking worker, before the first event
//! is sent: a refusal is therefore an HTTP error, never a stream that breaks
//! off.

use axum::response::IntoResponse;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures::stream;
use std::convert::Infallible;
use std::time::Instant;
use tracing::warn;
use velesdb_core::metrics::QueryKind;

use std::sync::Arc;

use crate::handlers::counted::CountedQuery;
use crate::handlers::helpers::{core_error_body, worker_failure};
use crate::types::ErrorResponse;
use crate::AppState;

use super::types::{
    StreamDoneEvent, StreamErrorEvent, StreamNodeEvent, StreamStatsEvent, StreamTraverseParams,
    TraversalResultItem,
};

/// Interval (in nodes) between periodic stats events.
const STATS_INTERVAL: usize = 100;

/// Stream graph traversal results via SSE.
///
/// The traversal runs to completion first, then its events are sent:
/// - `node`: each node reached
/// - `stats`: `nodes_visited` and `elapsed_ms`, after every 100th `node` event
/// - `done`: `total_nodes`, `max_depth_reached` and `elapsed_ms`, last
/// - `error`: sent alone instead, when the traversal worker fails
#[utoipa::path(
    get,
    path = "/collections/{name}/graph/traverse/stream",
    tag = "graph",
    params(
        ("name" = String, Path, description = "Collection name"),
        StreamTraverseParams
    ),
    responses(
        (status = 200, description = "SSE stream of traversal events (node, stats, done, error)"),
        (status = 400, description = "Invalid algorithm (use 'bfs' or 'dfs'), a traversal deeper than the max_depth guard-rail or reaching more nodes than max_cardinality (VELES-027), a scope narrowing graph reads cannot apply (VELES-009), or a read the access gate denied with a client error (its own code)", body = ErrorResponse),
        (status = 404, description = "Collection not found", body = ErrorResponse),
        (status = 503, description = "The traversal ran past the server's time limit (VELES-027)", body = ErrorResponse),
        (status = 409, response = crate::types::NotAGraphCollection)
    )
)]
pub async fn stream_traverse(
    State(state): State<Arc<AppState>>,
    Path(collection): Path<String>,
    Query(params): Query<StreamTraverseParams>,
) -> axum::response::Response {
    let start_time = Instant::now();
    let counted = CountedQuery::begin(&state, QueryKind::Graph);

    // Resolved and gated like every other graph read: a missing collection
    // answers 404 and a non-graph one 409, as `POST /graph/traverse` does,
    // rather than a 200 stream carrying only an `error` event; a denial or
    // a scope refuses the request (fail closed).
    let coll = match super::handlers::graph_read_preamble(
        &state,
        &collection,
        velesdb_core::observer::QueryOperationKind::GraphTraversal,
        "graph reads",
    )
    .await
    {
        Ok(coll) => coll,
        Err(refusal) => return refusal.into_response(),
    };

    // An unknown algorithm must be rejected with the same 400 the
    // non-streaming traverse endpoint returns for its strategy, not silently
    // streamed as BFS (#2755).
    let use_bfs = match params.algorithm.to_lowercase().as_str() {
        "bfs" => true,
        "dfs" => false,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!(
                        "Invalid algorithm '{}'. Use 'bfs' or 'dfs'.",
                        params.algorithm
                    ),
                    code: None,
                }),
            )
                .into_response();
        }
    };

    let traversal = tokio::task::spawn_blocking(move || {
        let results = run_traversal_blocking(&coll, use_bfs, &params)?;
        Ok(build_success_events(results, start_time))
    });
    let events = match traversal.await {
        Ok(Ok(events)) => {
            counted.succeeded();
            events
        }
        Ok(Err(refused)) => return core_error_body(&refused).into_response(),
        // A panic in the worker. An `error` event keeps the answer a
        // well-formed stream.
        Err(e) => build_error_events(worker_failure("traversal", &e).to_string()),
    };

    Sse::new(stream::iter(events))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Runs the graph traversal synchronously on the calling (blocking)
/// thread. Factored out of the handler so it can be invoked from
/// `tokio::task::spawn_blocking` without leaking async internals.
fn run_traversal_blocking(
    coll: &velesdb_core::GraphCollection,
    use_bfs: bool,
    params: &StreamTraverseParams,
) -> velesdb_core::Result<Vec<TraversalResultItem>> {
    use velesdb_core::collection::graph::TraversalConfig;

    let rel_types = parse_relationship_types(params.relationship_types.as_deref());

    let config = TraversalConfig::with_range(1, params.max_depth)
        .with_limit(params.limit)
        .with_rel_types(rel_types);

    let raw = if use_bfs {
        coll.traverse_bfs(params.start_node, &config)
    } else {
        coll.traverse_dfs(params.start_node, &config)
    }?;

    let items = raw.into_iter().map(|r| TraversalResultItem {
        target_id: r.target_id,
        depth: r.depth,
        path: r.path,
    });
    Ok(items.collect())
}

/// Splits the comma-separated `relationship_types` query parameter.
///
/// Blank entries are dropped: core reads an empty list as "every type" but a
/// `""` entry as a type no edge carries, so an empty value
/// (`relationship_types=`) would otherwise filter out every edge and stream
/// an empty traversal instead of an unfiltered one.
fn parse_relationship_types(csv: Option<&str>) -> Vec<String> {
    csv.into_iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Serializes an SSE event payload to JSON, logging a warning if serialization fails.
///
/// All current event types contain only primitives and are practically infallible.
/// The fallback exists as a safety net: it emits a well-formed JSON error object
/// rather than the misleading `"{}"` that would silently mask a real schema bug.
fn serialize_sse_event<T: serde::Serialize>(event: &T, event_type: &str) -> String {
    serde_json::to_string(event).unwrap_or_else(|e| {
        warn!(event_type, error = %e, "SSE event serialization failed; sending error fallback");
        r#"{"error":"internal: event serialization failed"}"#.to_string()
    })
}

fn build_success_events(
    results: Vec<TraversalResultItem>,
    start_time: Instant,
) -> Vec<Result<Event, Infallible>> {
    let total = results.len();
    let mut max_depth: u32 = 0;
    let mut events: Vec<Result<Event, Infallible>> = Vec::with_capacity(total + 2);

    for (i, item) in results.into_iter().enumerate() {
        if item.depth > max_depth {
            max_depth = item.depth;
        }

        let node_event = StreamNodeEvent {
            id: item.target_id,
            depth: item.depth,
            path: item.path,
        };
        let event_data = serialize_sse_event(&node_event, "node");
        events.push(Ok(Event::default().event("node").data(event_data)));

        if (i + 1) % STATS_INTERVAL == 0 {
            let stats_event = StreamStatsEvent {
                nodes_visited: i + 1,
                elapsed_ms: elapsed_ms(start_time),
            };
            let stats_data = serialize_sse_event(&stats_event, "stats");
            events.push(Ok(Event::default().event("stats").data(stats_data)));
        }
    }

    let done_event = StreamDoneEvent {
        total_nodes: total,
        max_depth_reached: max_depth,
        elapsed_ms: elapsed_ms(start_time),
    };
    let done_data = serialize_sse_event(&done_event, "done");
    events.push(Ok(Event::default().event("done").data(done_data)));

    events
}

fn build_error_events(error: String) -> Vec<Result<Event, Infallible>> {
    let error_event = StreamErrorEvent { error };
    let error_data = serialize_sse_event(&error_event, "error");
    vec![Ok(Event::default().event("error").data(error_data))]
}

/// Returns elapsed milliseconds since `start_time`.
///
/// The cast from `u128` to `u64` is safe because `u64::MAX` milliseconds
/// corresponds to ~584 million years, which no request will ever reach.
#[inline]
fn elapsed_ms(start_time: Instant) -> u64 {
    start_time.elapsed().as_millis() as u64
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
