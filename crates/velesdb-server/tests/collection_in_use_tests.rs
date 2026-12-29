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

/// Makes the collection `v` in the data directory `dir`, and locks it as the
/// process that has it open does.
fn held(dir: &TempDir) -> std::fs::File {
    let v = dir.path().join("v");
    let metric = velesdb_core::DistanceMetric::Cosine;
    let mode = velesdb_core::StorageMode::Full;
    let created = velesdb_core::VectorCollection::create(v.clone(), "v", 2, metric, mode);
    drop(created.expect("test: collection"));
    let lock = std::fs::File::create(v.join("collection.lock")).expect("test: lock file");
    lock.lock().expect("test: lock");
    lock
}

#[tokio::test]
async fn every_route_says_that_another_process_has_the_collection() {
    let dir = TempDir::new().expect("test: tempdir");
    let theirs = held(&dir);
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

#[tokio::test]
async fn a_collection_in_use_is_named_beside_the_open_ones() {
    let dir = TempDir::new().expect("test: tempdir");
    let theirs = held(&dir);
    let app = create_test_app(&dir);
    let names = || call(&app, ("GET", "/collections", Value::Null));

    let (_, held) = names().await;
    drop(theirs);
    call(&app, ("GET", "/collections/v", Value::Null)).await;
    let (_, asked_for) = names().await;

    let read = |said: &str| serde_json::from_str::<Value>(said).expect("test: json");
    let expected =
        |open: &[&str], not_open: &[&str]| json!({ "collections": open, "not_open": not_open });
    assert_eq!(read(&held), expected(&[], &["v"]));
    assert_eq!(read(&asked_for), expected(&["v"], &[]));
}

/// The process that has it may be ending, and is waited for a moment. This test
/// has one thread for every request: a lookup that waited on it would answer
/// `503` within its first poll, and hold the others until then. The create and
/// the delete look for no collection that nothing has asked for yet, and wait
/// for none.
#[tokio::test]
async fn the_wait_for_a_collection_in_use_holds_no_other_request() {
    let mut holding = Vec::new();
    for request in requests() {
        let dir = TempDir::new().expect("test: tempdir");
        let app = create_test_app(&dir);
        let _theirs = held(&dir);
        let route = format!("{} {}", request.0, request.1);
        let first_poll = tokio::time::timeout(std::time::Duration::ZERO, call(&app, request));
        if let Ok((StatusCode::SERVICE_UNAVAILABLE, body)) = first_poll.await {
            holding.push(format!("{route}: {body}"));
        }
    }
    assert!(holding.is_empty(), "{}", holding.join("\n"));
}
