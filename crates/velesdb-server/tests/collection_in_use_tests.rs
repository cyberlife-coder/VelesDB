//! A collection that another process has open: every route that needs it answers
//! `503` with `VELES-041`, and works once it is free.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use common::create_test_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

async fn call(app: &Router, (method, uri, body): (&str, &str, Value)) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: response");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: body");
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn requests() -> Vec<(&'static str, &'static str, Value)> {
    let query = |sql: &str| json!({ "query": sql, "params": {} });
    vec![
        ("GET", "/collections/v", Value::Null),
        ("GET", "/collections/v/points/1", Value::Null),
        ("GET", "/collections/v/graph/edges?label=x", Value::Null),
        (
            "POST",
            "/collections/v/points",
            json!({ "points": [{ "id": 1, "vector": [1.0, 0.0] }] }),
        ),
        (
            "POST",
            "/collections/v/search",
            json!({ "vector": [1.0, 0.0], "top_k": 1 }),
        ),
        ("POST", "/collections/v/match", query("MATCH (n) RETURN n")),
        ("POST", "/query", query("SELECT * FROM v LIMIT 1")),
        ("POST", "/aggregate", query("SELECT COUNT(*) FROM v")),
        ("POST", "/query/explain", query("SELECT * FROM v LIMIT 1")),
        (
            "POST",
            "/collections",
            json!({ "name": "v", "dimension": 2 }),
        ),
        ("DELETE", "/collections/v", Value::Null),
    ]
}

#[tokio::test]
async fn every_route_says_that_another_process_has_the_collection() {
    let dir = TempDir::new().expect("test: tempdir");
    let v = dir.path().join("v");
    let metric = velesdb_core::DistanceMetric::Cosine;
    let mode = velesdb_core::StorageMode::Full;
    let created = velesdb_core::VectorCollection::create(v.clone(), "v", 2, metric, mode);
    drop(created.expect("test: collection"));
    let theirs = std::fs::File::create(v.join("collection.lock")).expect("test: lock file");
    theirs.lock().expect("test: lock");
    let app = create_test_app(&dir);

    let mut wrong = Vec::new();
    for request in requests() {
        let route = format!("{} {}", request.0, request.1);
        let (status, body) = call(&app, request).await;
        let told_where = body.contains(&dir.path().display().to_string());
        if status != StatusCode::SERVICE_UNAVAILABLE || !body.contains("VELES-041") || told_where {
            wrong.push(format!("{route}: {status} {body}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    drop(theirs);
    let (status, body) = call(&app, ("GET", "/collections/v", Value::Null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
