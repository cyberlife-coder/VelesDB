//! What a REST error says beside its message: a hint only where it is true
//! of the error, and none on a refusal, whose message names its own remedy.

mod common;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use common::create_full_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::{
    AccessDecision, Database, DatabaseObserver, Error, Point, QueryAccessContext, VelesConfig,
};

const CAP: usize = 5;

/// A collection `c` of ten 4-dimensional points.
fn seed(db: &Database) {
    db.create_vector_collection("c", 4, velesdb_core::DistanceMetric::Cosine)
        .expect("test: create");
    let points = (1..=10_u8).map(|id| {
        let payload = json!({"n": id, "content": "alpha"});
        Point::new(
            u64::from(id),
            vec![1.0, f32::from(id), 0.5, 0.25],
            Some(payload),
        )
    });
    db.get_vector_collection("c")
        .expect("test: collection")
        .upsert(points.collect::<Vec<_>>())
        .expect("test: upsert");
}

/// The production router over `c`, under a ceiling of [`CAP`] rows.
fn ceiled_app() -> (TempDir, Router) {
    let dir = TempDir::new().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.search.max_results = CAP;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    seed(&db);
    let (router, _state) = create_full_app(db);
    (dir, router)
}

/// Denies every read, naming a filter: a word an error's text can hold
/// without a fault in the request's filter.
struct DenyReads;

impl DatabaseObserver for DenyReads {
    fn on_query_request(&self, _: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        Ok(AccessDecision::Deny(Error::AccessDenied(
            "no filter or dimension lets you read this".to_string(),
        )))
    }
}

fn denied_app() -> (TempDir, Router) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), Arc::new(DenyReads)).expect("test: open");
    seed(&db);
    let (router, _state) = create_full_app(db);
    (dir, router)
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

/// Every typed read that takes a number of rows, asking for `k`.
fn typed_reads(k: usize) -> Vec<(&'static str, Value)> {
    let v = json!([1.0, 0.0, 0.0, 0.0]);
    vec![
        ("search", json!({"vector": v, "top_k": k})),
        ("search/ids", json!({"vector": v, "top_k": k})),
        ("search/text", json!({"query": "alpha", "top_k": k})),
        (
            "search/hybrid",
            json!({"vector": v, "query": "alpha", "top_k": k}),
        ),
        (
            "search/batch",
            json!({"searches": [{"vector": v, "top_k": k}]}),
        ),
        ("search/multi", json!({"vectors": [v, v], "top_k": k})),
        ("search/multi/ids", json!({"vectors": [v, v], "top_k": k})),
        (
            "match",
            json!({"query": format!("MATCH (x) RETURN x LIMIT {k}")}),
        ),
    ]
}

/// A statement of each endpoint that runs or plans one, asking for `k` rows.
fn statements(k: usize) -> Vec<(&'static str, String)> {
    vec![
        ("/query", format!("SELECT * FROM c LIMIT {k}")),
        ("/query", format!("MATCH (x) RETURN x LIMIT {k}")),
        (
            "/query",
            format!("SELECT n, COUNT(*) FROM c GROUP BY n LIMIT {k}"),
        ),
        (
            "/aggregate",
            format!("SELECT n, COUNT(*) FROM c GROUP BY n LIMIT {k}"),
        ),
    ]
}

/// The error of a typed read: core's `code`, and a message with no hint.
fn assert_typed_without_hint(uri: &str, body: &Value, code: &str) {
    assert_eq!(body["code"], code, "{uri}: {body}");
    let error = body["error"].as_str().unwrap_or_default();
    assert!(!error.contains("Hint"), "{uri}: {error}");
}

/// The error of a statement: `code` in its message, and an empty `hint`,
/// which the response always holds.
fn assert_statement_without_hint(context: &str, body: &Value, code: &str) {
    let error = &body["error"];
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains(code), "{context}: {body}");
    assert_eq!(error["hint"], "", "{context}: {body}");
}

/// The refusal of the result ceiling names the ceiling and both remedies:
/// advice about empty results, a `GROUP BY` or the query's semantics beside
/// it is false.
#[tokio::test]
async fn a_ceiling_refusal_carries_no_hint() {
    let (_dir, app) = ceiled_app();
    for (path, body) in typed_reads(CAP + 1) {
        let (_, body) = post(&app, &format!("/collections/c/{path}"), body).await;
        assert_typed_without_hint(path, &body, "VELES-027");
    }
    for (uri, sql) in statements(CAP + 1) {
        let (_, body) = post(&app, uri, json!({"query": sql, "collection": "c"})).await;
        assert_statement_without_hint(&format!("{uri} {sql}"), &body, "VELES-027");
    }
}

/// A read the policy denied is no fault of the request: nothing in it is
/// worth changing, whatever words the policy's message holds.
#[tokio::test]
async fn a_denied_read_carries_no_hint() {
    let (_dir, app) = denied_app();
    for (path, body) in typed_reads(3) {
        let (status, body) = post(&app, &format!("/collections/c/{path}"), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_typed_without_hint(path, &body, "VELES-037");
    }
    let explained = statements(3)
        .into_iter()
        .map(|(_, sql)| ("/query/explain", sql));
    for (uri, sql) in statements(3).into_iter().chain(explained) {
        for analyze in [false, true] {
            let request = json!({
                "query": sql,
                "collection": "c",
                "params": {"_collection": "c"},
                "analyze": analyze
            });
            let (status, body) = post(&app, uri, request).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {sql}: {body}");
            assert_statement_without_hint(&format!("{uri} {sql}"), &body, "VELES-037");
        }
    }
}

/// A search over a sparse index that does not exist says so, and nothing
/// about filters or empty results.
#[tokio::test]
async fn a_missing_sparse_index_carries_no_hint() {
    let (_dir, app) = ceiled_app();
    let request = json!({
        "sparse_vectors": {"bm42": {"indices": [1], "values": [1.0]}},
        "sparse_index": "bm42",
        "top_k": 3
    });
    let (_, body) = post(&app, "/collections/c/search", request).await;
    assert_eq!(
        body["error"], "[VELES-009] Configuration error: Sparse index 'bm42' not found",
        "{body}"
    );
}

const DIMENSION_HINT: &str = "use embeddings with the same dimension as the \
    collection or create a new collection with the target dimension";

/// The hints that are true of their error stay: a vector of the wrong
/// dimension, a filter that does not parse.
#[tokio::test]
async fn an_error_the_request_can_fix_keeps_its_hint() {
    let (_dir, app) = ceiled_app();
    let short = json!([1.0, 0.0]);
    let (_, body) = post(
        &app,
        "/collections/c/search",
        json!({"vector": short, "top_k": 3}),
    )
    .await;
    let error = body["error"].as_str().unwrap_or_default();
    assert!(
        error.ends_with(&format!("Hint: {DIMENSION_HINT}.")),
        "{body}"
    );

    let filter = json!({"type": "eq", "field": "n"});
    let searches = json!([{"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 3, "filter": filter}]);
    let (_, body) = post(
        &app,
        "/collections/c/search/batch",
        json!({"searches": searches}),
    )
    .await;
    let error = body["error"].as_str().unwrap_or_default();
    assert!(error.contains("Invalid filter at index 0"), "{body}");
    assert!(error.contains("Hint: validate filter syntax"), "{body}");
    assert!(!error.contains("broader query"), "{body}");

    let rows = "SELECT * FROM c WHERE vector NEAR $v LIMIT 3";
    let count = "SELECT COUNT(*) FROM c WHERE vector NEAR $v";
    for (uri, sql) in [
        ("/query", rows),
        ("/query", count),
        ("/aggregate", count),
        ("/query/explain", rows),
    ] {
        let request = json!({"query": sql, "params": {"v": short}, "analyze": true});
        let (_, body) = post(&app, uri, request).await;
        assert_eq!(body["error"]["hint"], DIMENSION_HINT, "{uri} {sql}: {body}");
    }
}

/// What a statement is does not say what is wrong with it: one that holds no
/// `GROUP BY`, or whose syntax and target are fine, is not told to check them.
#[tokio::test]
async fn a_statement_is_not_told_to_check_what_it_does_not_hold() {
    let (_dir, app) = ceiled_app();
    for sql in [
        "SELECT COUNT(*) FROM c WHERE n = (SELECT n FROM c LIMIT 2)",
        "DELETE FROM c WHERE vector NEAR $v",
    ] {
        let request = json!({"query": sql, "params": {"v": [1.0, 0.0, 0.0, 0.0]}});
        let (status, body) = post(&app, "/query", request).await;
        assert!(status.is_client_error(), "{sql}: {body}");
        assert_eq!(body["error"]["hint"], "", "{sql}: {body}");
    }
}
