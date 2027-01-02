//! Integration tests for `POST /collections/{name}/stream/enable` (STREAM-5).
//!
//! Enabling streaming spawns the background drain task so a subsequent
//! `POST /collections/{name}/stream/insert` is accepted (202) instead of being
//! rejected with `409 Conflict` ("streaming not configured").

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::create_test_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const COLLECTION: &str = "streaming_enable";
const DIM: usize = 4;

async fn post(app: &axum::Router, uri: &str, body: Value) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("test: build request"),
        )
        .await
        .expect("test: request")
}

async fn create_collection(app: &axum::Router) {
    let resp = post(
        app,
        "/collections",
        json!({"name": COLLECTION, "dimension": DIM, "metric": "cosine"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "test setup: create");
}

#[tokio::test]
async fn test_rest_enable_streaming_success() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);
    create_collection(&app).await;

    // Before enabling, stream/insert is rejected with 409 (not configured).
    let before = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/insert"),
        json!({"id": 1, "vector": [0.1, 0.2, 0.3, 0.4]}),
    )
    .await;
    assert_eq!(
        before.status(),
        StatusCode::CONFLICT,
        "stream/insert should be 409 before streaming is enabled"
    );

    // Enable streaming with explicit (small) config.
    let enable = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/enable"),
        json!({"bufferSize": 1024, "batchSize": 32, "flushIntervalMs": 20}),
    )
    .await;
    assert_eq!(
        enable.status(),
        StatusCode::OK,
        "enable_streaming should return 200 OK"
    );

    // After enabling, the same insert is accepted (202).
    let after = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/insert"),
        json!({"id": 1, "vector": [0.1, 0.2, 0.3, 0.4]}),
    )
    .await;
    assert_eq!(
        after.status(),
        StatusCode::ACCEPTED,
        "stream/insert should be 202 once streaming is enabled"
    );
}

#[tokio::test]
async fn test_rest_enable_streaming_defaults_empty_body() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);
    create_collection(&app).await;

    // Empty body => all fields fall back to engine defaults.
    let enable = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/enable"),
        json!({}),
    )
    .await;
    assert_eq!(
        enable.status(),
        StatusCode::OK,
        "enable_streaming with empty body should succeed via defaults"
    );
}

#[tokio::test]
async fn test_rest_enable_streaming_collection_not_found() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);

    let resp = post(&app, "/collections/does_not_exist/stream/enable", json!({})).await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "enable_streaming on a missing collection should return 404"
    );
}

/// A streamed point of the wrong dimension is refused by core — the check an
/// upsert runs — with core's code, before anything is queued.
#[tokio::test]
async fn test_rest_stream_insert_refuses_a_wrong_dimension_with_cores_code() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);
    create_collection(&app).await;
    let enable = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/enable"),
        json!({}),
    )
    .await;
    assert_eq!(enable.status(), StatusCode::OK, "test setup: enable");

    let resp = post(
        &app,
        &format!("/collections/{COLLECTION}/stream/insert"),
        json!({"id": 1, "vector": [0.1, 0.2]}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("test: body");
    let body: Value = serde_json::from_slice(&body).expect("test: json");
    assert_eq!(body["code"], "VELES-004", "{body}");
}

/// The point `id` as `GET` returns it, or the status that refuses it.
async fn get_point(app: &axum::Router, id: u64) -> Result<Value, StatusCode> {
    let uri = format!("/collections/{COLLECTION}/points/{id}");
    let request = Request::builder().uri(uri).body(Body::empty());
    let resp = app
        .clone()
        .oneshot(request.expect("test: build request"))
        .await
        .expect("test: request");
    if resp.status() != StatusCode::OK {
        return Err(resp.status());
    }
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await;
    Ok(serde_json::from_slice(&body.expect("test: body")).expect("test: json"))
}

/// A point read by id or by scroll has the sparse vectors it stores, in the
/// form an upsert takes: sent back as it was read, it is unchanged.
#[tokio::test]
async fn a_point_read_and_upserted_again_keeps_its_sparse_vectors() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);
    create_collection(&app).await;
    let points = format!("/collections/{COLLECTION}/points");
    let sent = json!({"points": [
        {"id": 1, "vector": [0.5, 0.5, 0.5, 0.5], "payload": {"t": "a"},
         "sparse_vector": {"7": 1.5}, "sparse_vectors": {"title": {"3": 0.5, "9": 2.0}}},
        {"id": 2, "vector": [0.5, 0.5, 0.5, 0.5]},
    ]});
    let wrote = post(&app, &points, sent).await;
    assert_eq!(wrote.status(), StatusCode::OK, "test setup: upsert");

    let read = get_point(&app, 1).await.expect("test: point 1");
    let stored = json!({
        "": {"indices": [7], "values": [1.5]},
        "title": {"indices": [3, 9], "values": [0.5, 2.0]},
    });
    assert_eq!(read["sparse_vectors"], stored, "{read}");
    let bare = get_point(&app, 2).await.expect("test: point 2");
    assert!(bare.get("sparse_vectors").is_none(), "{bare}");

    let scrolled = post(&app, &format!("{points}/scroll"), json!({})).await;
    let body = axum::body::to_bytes(scrolled.into_body(), usize::MAX).await;
    let page: Value = serde_json::from_slice(&body.expect("test: body")).expect("test: json");
    assert_eq!(page["points"], json!([read, bare]));

    let again = post(&app, &points, json!({"points": page["points"]})).await;
    assert_eq!(
        again.status(),
        StatusCode::OK,
        "what was read is a point to upsert"
    );
    assert_eq!(get_point(&app, 1).await, Ok(read));
}

/// The streaming insert stores the sparse vectors of its point, which it
/// used to drop, and refuses a malformed one before anything is queued.
#[tokio::test]
async fn a_streamed_point_keeps_its_sparse_vectors() {
    let temp = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&temp);
    create_collection(&app).await;
    let enable = format!("/collections/{COLLECTION}/stream/enable");
    let enabled = post(&app, &enable, json!({"flush_interval_ms": 5})).await;
    assert_eq!(enabled.status(), StatusCode::OK, "test setup: enable");

    let insert = format!("/collections/{COLLECTION}/stream/insert");
    let point = |id: u64, sparse: Value| json!({"id": id, "vector": [0.5, 0.5, 0.5, 0.5], "sparse_vectors": {"title": sparse}});
    let unpaired = json!({"indices": [1, 2], "values": [0.5]});
    let refused = post(&app, &insert, point(2, unpaired)).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let accepted = post(&app, &insert, point(1, json!({"3": 0.5}))).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let read = async {
        loop {
            match get_point(&app, 1).await {
                Ok(read) => break read,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
            }
        }
    };
    let read = tokio::time::timeout(std::time::Duration::from_secs(30), read).await;
    let read = read.expect("test: the drain stores the point");
    let stored = json!({"title": {"indices": [3], "values": [0.5]}});
    assert_eq!(read["sparse_vectors"], stored, "{read}");
    assert_eq!(get_point(&app, 2).await, Err(StatusCode::NOT_FOUND));
}
