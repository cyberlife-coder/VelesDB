//! The guard-rails bound the three traversal routes, and a refusal is an HTTP
//! error on each, the event stream included.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

/// The graph `1 -> 2 -> ... -> 13`.
async fn chain(temp_dir: &TempDir) -> Router {
    let (_, state) = common::create_test_app_with_state(temp_dir);
    let app = velesdb_server::routes::api_routes().with_state(state);
    let graph = json!({"name": "kg", "collection_type": "graph"});
    let (status, body) = common::call_json(&app, "POST", "/collections", &graph).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for node in 1..=13 {
        let uri = format!("/collections/kg/graph/nodes/{node}/payload");
        let (status, body) = common::call_json(&app, "PUT", &uri, &json!({"payload": {}})).await;
        assert!(status.is_success(), "{body}");
    }
    for node in 1..13 {
        let edge = json!({"id": node, "source": node, "target": node + 1, "label": "NEXT"});
        let (status, body) =
            common::call_json(&app, "POST", "/collections/kg/graph/edges", &edge).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    app
}

/// Asks the three routes for every node within `max_depth` of node 1, by both
/// strategies where there are two.
async fn ask(app: &Router, max_depth: u32) -> Vec<(String, StatusCode, String)> {
    let mut answers = Vec::new();
    for (uri, body) in [
        ("", json!({"source": 1, "strategy": "bfs"})),
        ("", json!({"source": 1, "strategy": "dfs"})),
        ("/parallel", json!({"sources": [1]})),
    ] {
        let mut body = body;
        body["max_depth"] = max_depth.into();
        body["limit"] = 100.into();
        let uri = format!("/collections/kg/graph/traverse{uri}");
        let (status, answer) = common::call_json(app, "POST", &uri, &body).await;
        answers.push((format!("{uri} {body}"), status, answer.to_string()));
    }
    for algorithm in ["bfs", "dfs"] {
        let uri = format!(
            "/collections/kg/graph/traverse/stream?start_node=1&algorithm={algorithm}\
             &max_depth={max_depth}&limit=100"
        );
        let request = Request::get(&uri).body(Body::empty());
        let answer = app.clone().oneshot(request.expect("test: a request")).await;
        let answer = answer.expect("test: an answer");
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        let body = String::from_utf8(body.expect("test: a body").to_vec());
        answers.push((uri, status, body.expect("test: text")));
    }
    answers
}

async fn set_rails(app: &Router, rails: &Value) {
    let (status, body) = common::call_json(app, "PUT", "/guardrails", rails).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_traversal_past_a_guard_rail_is_refused_on_every_route() {
    let temp_dir = TempDir::new().expect("test: tempdir");
    let app = chain(&temp_dir).await;
    for (asked, status, body) in ask(&app, 10).await {
        assert_eq!(status, StatusCode::OK, "{asked}: {body}");
    }
    for (asked, status, body) in ask(&app, 4_000_000_000).await {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{asked}: {body}");
        assert!(body.contains("VELES-027"), "{asked}: {body}");
    }

    set_rails(&app, &json!({"max_depth": 12})).await;
    for (asked, status, body) in ask(&app, 4_000_000_000).await {
        assert_eq!(status, StatusCode::OK, "{asked}: {body}");
    }

    set_rails(&app, &json!({"max_cardinality": 5})).await;
    for (asked, status, body) in ask(&app, 10).await {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{asked}: {body}");
        assert!(body.contains("VELES-027"), "{asked}: {body}");
    }
}
