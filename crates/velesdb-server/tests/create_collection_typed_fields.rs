//! The structured settings of `POST /collections` are fields of the request,
//! read with it: one of the wrong shape is a malformed body, answered as any
//! other (`422`, naming the field) before anything is created, and the
//! `OpenAPI` document says what each holds.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use common::create_test_app;

async fn send(app: &Router, method: &str, uri: &str, body: Option<&Value>) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: body");
    let text = String::from_utf8(bytes.to_vec()).expect("test: text");
    (status, text)
}

/// Whatever the collection type, one that does not use the field included:
/// it is the body that is wrong.
#[tokio::test]
async fn a_setting_of_the_wrong_shape_is_a_malformed_body() {
    let dir = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&dir);
    let wrong = [
        ("async_index_builder", json!({ "merge_threshold": "many" })),
        ("deferred_indexing", json!({ "enabled": "yes" })),
        ("graph_schema", json!("not an object")),
        (
            "graph_schema",
            json!({ "schemaless": false, "node_types": [{}] }),
        ),
    ];
    for kind in ["vector", "graph", "metadata_only"] {
        for (field, value) in &wrong {
            let mut body = json!({ "name": "refused", "dimension": 8, "collection_type": kind });
            body[*field] = value.clone();
            let (status, answer) = send(&app, "POST", "/collections", Some(&body)).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{kind}, {field}: {answer}"
            );
            assert!(
                answer.contains(field),
                "{kind}: the field is named: {answer}"
            );
        }
    }
    let (status, _) = send(&app, "GET", "/collections/refused", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing was created");
}

/// `null` is a setting left out, and every one given is kept.
#[tokio::test]
async fn the_settings_given_are_the_ones_kept() {
    let dir = TempDir::new().expect("test: temp dir");
    let app = create_test_app(&dir);
    let deferred = json!({ "enabled": true, "merge_threshold": 64, "max_buffer_age_ms": 250 });
    let schema = json!({
        "schemaless": false,
        "node_types": [{ "name": "Person", "properties": { "age": "integer" } }],
        "edge_types": [],
    });
    let given = json!({
        "name": "given", "dimension": 8, "deferred_indexing": deferred, "async_index_builder": null
    });
    let graph = json!({ "name": "kg", "collection_type": "graph", "graph_schema": schema });
    for body in [&given, &graph] {
        let (status, answer) = send(&app, "POST", "/collections", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }
    let config = |text: String| serde_json::from_str::<Value>(&text).expect("test: json");
    let (_, kept) = send(&app, "GET", "/collections/given/config", None).await;
    let kept = config(kept);
    assert_eq!(kept["deferred_indexing"], deferred);
    assert!(kept.get("async_index_builder").is_none(), "{kept}");
    let (_, kept) = send(&app, "GET", "/collections/kg/config", None).await;
    assert_eq!(config(kept)["graph_schema"], schema);
}
