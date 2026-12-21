//! A write sent to `/query` returns the rows it wrote only to a caller the
//! read gate lets read them (core's contract, `VELESQL_SPEC`, DML results):
//! under an observer that denies reads, `UPDATE` and `INSERT` run and answer
//! one row, `{"affected_count": N}`, never a row they wrote.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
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
use velesdb_core::observer::{AccessDecision, QueryAccessContext};
use velesdb_core::DatabaseObserver;

/// Denies every read once `deny` is set; allows every write.
#[derive(Default)]
struct DenyReads {
    deny: AtomicBool,
}

impl DatabaseObserver for DenyReads {
    fn on_query_request(&self, _ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        Ok(if self.deny.load(Ordering::SeqCst) {
            AccessDecision::Deny(velesdb_core::Error::Query("reads denied".to_string()))
        } else {
            AccessDecision::Allow
        })
    }
}

async fn send(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: build request");
    let response = app.clone().oneshot(request).await.expect("test: request");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// `items`: rows 1..4, `x = id`; reads denied from then on.
async fn setup() -> (TempDir, Router) {
    let dir = TempDir::new().expect("test: dir");
    let observer = Arc::new(DenyReads::default());
    let db = velesdb_core::Database::open_with_observer(dir.path(), observer.clone())
        .expect("test: open db");
    let (app, _state) = create_full_app(db);
    let collection = json!({"name": "items", "dimension": 4, "metric": "cosine"});
    let (status, _) = send(&app, "/collections", collection).await;
    assert_eq!(status, StatusCode::CREATED);
    let points: Vec<Value> = (1..=4)
        .map(|id| json!({"id": id, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"x": id}}))
        .collect();
    let (status, _) = send(
        &app,
        "/collections/items/points",
        json!({ "points": points }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    observer.deny.store(true, Ordering::SeqCst);
    (dir, app)
}

async fn query(app: &Router, sql: &str) -> (StatusCode, Value) {
    let params = json!({"v": [1.0, 0.0, 0.0, 0.0]});
    send(app, "/query", json!({"query": sql, "params": params})).await
}

#[tokio::test]
async fn under_denial_a_write_answers_its_count_and_no_row() {
    let (_dir, app) = setup().await;
    let (status, denied) = query(&app, "SELECT * FROM items LIMIT 1").await;
    assert_ne!(status, StatusCode::OK, "reads are denied: {denied}");

    for (sql, count) in [
        ("UPDATE items SET y = 1 WHERE x > 1", 3),
        ("INSERT INTO items (id, vector, x) VALUES (9, $v, 9)", 1),
    ] {
        let (status, body) = query(&app, sql).await;
        assert_eq!(status, StatusCode::OK, "{sql}: {body}");
        let results = body["results"].as_array().expect("test: results");
        assert_eq!(results.len(), 1, "{sql}: {body}");
        assert_eq!(results[0]["affected_count"], count, "{sql}: {body}");
        assert!(results[0].get("x").is_none(), "no row written: {body}");
    }
}
