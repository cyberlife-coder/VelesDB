//! Every REST route that takes a point reads it, and stores it, the same way.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{call_json, create_test_app};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const ROUTES: [&str; 2] = ["points", "points/stream"];

/// Writes `point` to the collection `c` through `route`.
async fn write(app: &axum::Router, route: &str, point: &Value) -> Value {
    let (content_type, body) = match route {
        "points" => ("application/json", json!({ "points": [point] })),
        _ => ("application/x-ndjson", point.clone()),
    };
    let request = Request::builder()
        .method("POST")
        .uri(format!("/collections/c/{route}"))
        .header("Content-Type", content_type)
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: answer");
    assert_eq!(response.status(), StatusCode::OK, "{route} {point}");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    serde_json::from_slice(&bytes.expect("test: body")).expect("test: JSON")
}

async fn read(app: &axum::Router, id: u64) -> Value {
    let uri = format!("/collections/c/points/{id}");
    let (status, point) = call_json(app, "GET", &uri, &Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{point}");
    point
}

async fn app(dir: &TempDir) -> axum::Router {
    let app = create_test_app(dir);
    let create = json!({"name": "c", "dimension": 2, "metric": "dot"});
    let (status, _) = call_json(&app, "POST", "/collections", &create).await;
    assert_eq!(status, StatusCode::CREATED);
    app
}

#[tokio::test]
async fn a_sparse_vector_is_read_in_every_form_on_every_route() {
    let dir = TempDir::new().expect("test: tempdir");
    let app = app(&dir).await;
    let arrays = json!({"indices": [3, 7], "values": [0.5, 1.5]});
    let weights = json!({"3": 0.5, "7": 1.5});
    let points = [
        json!({"id": 1, "vector": [1.0, 0.0], "sparse_vector": weights, "sparse_vectors": {"t": arrays}}),
        json!({"id": "1", "vector": [1.0, 0.0], "sparse_vector": arrays, "sparse_vectors": {"t": weights}}),
    ];
    for route in ROUTES {
        for point in &points {
            write(&app, route, point).await;
            let stored = read(&app, 1).await;
            let expected = json!({"": arrays, "t": arrays});
            assert_eq!(stored["sparse_vectors"], expected, "{route} {point}");
            // A bare point between two: what the next one shows is its own.
            write(&app, route, &json!({"id": 1, "vector": [1.0, 0.0]})).await;
        }
    }
}

/// A point that was read, changed and sent back is exactly what was sent.
#[tokio::test]
async fn a_point_replaces_the_one_its_id_stores_on_every_route() {
    let dir = TempDir::new().expect("test: tempdir");
    let app = app(&dir).await;
    for route in ROUTES {
        let whole = json!({"id": 1, "vector": [1.0, 0.0], "payload": {"a": 1, "b": 2},
            "sparse_vectors": {"": {"indices": [3], "values": [0.5]}}});
        write(&app, route, &whole).await;
        let mut point = read(&app, 1).await;
        assert!(point["sparse_vectors"].is_object(), "{route}: {point}");

        let fields = point.as_object_mut().expect("test: an object");
        fields.remove("sparse_vectors");
        fields.insert("payload".to_string(), json!({"b": 3}));
        write(&app, route, &point).await;
        let stored = read(&app, 1).await;
        assert_eq!(stored["payload"], json!({"b": 3}), "{route}");
        assert!(stored.get("sparse_vectors").is_none(), "{route}: {stored}");

        write(&app, route, &json!({"id": 1, "vector": [1.0, 0.0]})).await;
        let stored = read(&app, 1).await;
        assert!(stored["payload"].is_null(), "{route}: {stored}");
    }
}
