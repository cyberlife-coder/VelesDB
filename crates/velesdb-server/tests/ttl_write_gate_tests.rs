//! What `PATCH /collections/{name}/points/{id}/ttl` answers, and in which
//! order it decides it: the body, then the access policy, then the collection
//! and the point, then the payload.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::{http::StatusCode, Router};
use common::{call_json, create_test_app_with_observer};
use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::DatabaseObserver;

/// Refuses every mutation once `deny` is set.
#[derive(Default)]
struct DenyWrites {
    deny: AtomicBool,
}

impl DatabaseObserver for DenyWrites {
    fn on_dml_mutation_request(&self, _: &str, _: &str) -> velesdb_core::Result<()> {
        if self.deny.load(Ordering::SeqCst) {
            return Err(velesdb_core::Error::AccessDenied("read-only".to_string()));
        }
        Ok(())
    }
}

/// `items`: point 1 with fields, point 2 whose payload is a string.
async fn setup() -> (TempDir, Router, Arc<DenyWrites>) {
    let dir = TempDir::new().expect("test: dir");
    let observer = Arc::new(DenyWrites::default());
    let app = create_test_app_with_observer(&dir, observer.clone());
    let collection = json!({"name": "items", "dimension": 2, "metric": "cosine"});
    let (status, _) = call_json(&app, "POST", "/collections", &collection).await;
    assert_eq!(status, StatusCode::CREATED);
    let points = json!({"points": [
        {"id": 1, "vector": [1.0, 0.0], "payload": {"x": 1}},
        {"id": 2, "vector": [0.0, 1.0], "payload": "text"}
    ]});
    let (status, _) = call_json(&app, "POST", "/collections/items/points", &points).await;
    assert_eq!(status, StatusCode::OK);
    (dir, app, observer)
}

async fn set_ttl(app: &Router, point: &str, body: Value) -> (StatusCode, Value) {
    let uri = format!("/collections/{point}/ttl");
    call_json(app, "PATCH", &uri, &body).await
}

#[tokio::test]
async fn a_refused_caller_learns_nothing_of_the_collection() {
    let (_dir, app, observer) = setup().await;
    observer.deny.store(true, Ordering::SeqCst);
    let mut answers = Vec::new();
    for point in [
        "items/points/1",
        "items/points/99",
        "items/points/2",
        "absent/points/1",
    ] {
        let (status, body) = set_ttl(&app, point, json!({"ttl_seconds": 60})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{point}: {body}");
        assert_eq!(body["code"], "VELES-037", "{point}");
        answers.push(body);
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "the same answer for each: {answers:?}");
    let (status, _) = set_ttl(&app, "absent/points/1", json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "the body first");
}

#[tokio::test]
async fn an_allowed_caller_is_told_what_is_missing() {
    let (_dir, app, _observer) = setup().await;
    for (point, status, code) in [
        ("items/points/1", StatusCode::NO_CONTENT, Value::Null),
        ("absent/points/1", StatusCode::NOT_FOUND, json!("VELES-002")),
        ("items/points/99", StatusCode::NOT_FOUND, json!("VELES-003")),
        (
            "items/points/2",
            StatusCode::BAD_REQUEST,
            json!("VELES-017"),
        ),
    ] {
        let (answered, body) = set_ttl(&app, point, json!({"ttl_seconds": 60})).await;
        assert_eq!(
            (answered, &body["code"]),
            (status, &code),
            "{point}: {body}"
        );
        if point == "items/points/99" {
            let message = body["error"].as_str().unwrap_or_default();
            assert!(message.ends_with("in collection 'items'"), "{message}");
        }
    }
}
