//! Which collections the index endpoints address: a vector collection.
//!
//! The reference said "create a property index on a graph collection". The
//! handlers resolve a vector collection, so a graph or a metadata-only
//! collection answers `404` with `VELES-002`, as a name that does not exist
//! does. The documentation now says so; this pins what it says.
//!
//! Driven through `routes::api_routes()`, the production route table.

mod common;

use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use tempfile::TempDir;

fn app(temp_dir: &TempDir) -> Router {
    let (_, state) = common::create_test_app_with_state(temp_dir);
    velesdb_server::routes::api_routes().with_state(state)
}

async fn create(app: &Router, body: &Value) {
    let (status, json) = common::call_json(app, "POST", "/collections", body).await;
    assert_eq!(status, StatusCode::CREATED, "{json}");
}

async fn create_index(app: &Router, collection: &str) -> (StatusCode, Value) {
    let body = json!({ "label": "Person", "property": "email", "index_type": "hash" });
    common::call_json(
        app,
        "POST",
        &format!("/collections/{collection}/indexes"),
        &body,
    )
    .await
}

#[tokio::test]
async fn test_index_endpoints_address_a_vector_collection() {
    let temp_dir = TempDir::new().expect("test: tempdir");
    let app = app(&temp_dir);
    create(
        &app,
        &json!({ "name": "docs", "dimension": 4, "metric": "cosine" }),
    )
    .await;

    let (status, body) = create_index(&app, "docs").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) =
        common::call_json(&app, "GET", "/collections/docs/indexes", &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn test_index_endpoints_answer_404_for_a_graph_or_metadata_collection() {
    let temp_dir = TempDir::new().expect("test: tempdir");
    let app = app(&temp_dir);
    create(&app, &json!({ "name": "kg", "collection_type": "graph" })).await;
    create(
        &app,
        &json!({ "name": "meta", "collection_type": "metadata_only" }),
    )
    .await;

    for collection in ["kg", "meta", "absent"] {
        let (status, body) = create_index(&app, collection).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{collection}: {body}");
        assert_eq!(body["code"], "VELES-002", "{collection}: {body}");

        let uri = format!("/collections/{collection}/indexes");
        let (status, body) = common::call_json(&app, "GET", &uri, &json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{collection}: {body}");

        let uri = format!("/collections/{collection}/indexes/Person/email");
        let (status, body) = common::call_json(&app, "DELETE", &uri, &json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{collection}: {body}");
    }
}
