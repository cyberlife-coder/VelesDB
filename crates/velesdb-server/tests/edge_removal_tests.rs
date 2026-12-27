//! Both routes that remove an edge answer a removal the edge log refused
//! with the engine's error, and keep `404` for an edge that is not there.

mod common;

use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use tempfile::TempDir;

async fn graph_with_an_edge(dir: &TempDir) -> Router {
    let (_, state) = common::create_test_app_with_state(dir);
    let app = velesdb_server::routes::api_routes().with_state(state);
    common::create_graph_collection(&app, "kg").await;
    common::create_graph_node(&app, "kg", 1).await;
    common::create_graph_node(&app, "kg", 2).await;
    let edge = json!({ "id": 7, "source": 1, "target": 2, "label": "KNOWS" });
    let (status, body) =
        common::call_json(&app, "POST", "/collections/kg/graph/edges", &edge).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app
}

const ROUTES: [&str; 2] = ["/collections/kg/graph/edges/", "/collections/kg/relations/"];

#[tokio::test]
async fn an_absent_edge_is_not_found() {
    let dir = TempDir::new().expect("test: temp dir");
    let app = graph_with_an_edge(&dir).await;
    for route in ROUTES {
        let (status, body) =
            common::call_json(&app, "DELETE", &format!("{route}99"), &Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
        assert_eq!(body["code"], json!("VELES-020"), "{route}: {body}");
    }
}

#[tokio::test]
async fn a_removal_the_log_refuses_is_not_a_missing_edge() {
    let dir = TempDir::new().expect("test: temp dir");
    let app = graph_with_an_edge(&dir).await;
    // A directory in the log's place: no append opens it, as root either.
    let wal = dir.path().join("kg").join("edges.wal");
    std::fs::remove_file(&wal).expect("test: remove the log");
    std::fs::create_dir(&wal).expect("test: block the log");

    for route in ROUTES {
        let (status, body) =
            common::call_json(&app, "DELETE", &format!("{route}7"), &Value::Null).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{route}: {body}");
        assert_eq!(body["code"], json!("VELES-006"), "{route}: {body}");
    }

    let statement = json!({ "query": "DELETE EDGE 7 FROM kg" });
    let (status, body) = common::call_json(&app, "POST", "/query", &statement).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
}
