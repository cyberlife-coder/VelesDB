//! What a write sent to `/query` answers a caller the read gate denies
//! (core's contract, `VELESQL_SPEC`, Which rows DML reads and writes): an
//! `UPDATE` or a `DELETE` selects the rows it writes, so it is refused as
//! the `SELECT` is, whatever it would have matched; an `INSERT` states its
//! rows, runs, and answers `{"affected_count": N}`, never a row it wrote.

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
            AccessDecision::Deny(velesdb_core::Error::AccessDenied(
                "reads denied".to_string(),
            ))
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
async fn under_denial_a_write_that_selects_is_refused_as_the_select_is() {
    let (_dir, app) = setup().await;
    // The envelope's `code` names the statement's kind; the refusal is the same.
    let refusal = |body: &Value| body["error"]["message"].clone();
    let (denied, body) = query(&app, "SELECT * FROM items LIMIT 1").await;
    assert_eq!(denied, StatusCode::FORBIDDEN, "reads are denied: {body}");
    assert_eq!(refusal(&body), "[VELES-037] Access denied: reads denied");
    for sql in [
        "UPDATE items SET y = 1 WHERE x > 1",
        "UPDATE items SET y = 1 WHERE x > 1000",
        "DELETE FROM items WHERE x > 1",
        "DELETE FROM items WHERE id = 1000",
        "DELETE EDGE 1000 FROM items",
    ] {
        let (status, refused) = query(&app, sql).await;
        assert_eq!(
            (status, refusal(&refused)),
            (denied, refusal(&body)),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn under_denial_an_insert_answers_its_count_and_no_row() {
    let (_dir, app) = setup().await;
    let insert = "INSERT INTO items (id, vector, x) VALUES (9, $v, 9)";
    let (status, body) = query(&app, insert).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["results"].as_array().expect("test: results");
    assert_eq!(results.len(), 1, "{body}");
    assert_eq!(results[0]["affected_count"], 1, "{body}");
    assert!(results[0].get("x").is_none(), "no row written: {body}");
}
