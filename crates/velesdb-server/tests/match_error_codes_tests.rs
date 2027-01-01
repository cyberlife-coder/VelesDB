#![allow(clippy::doc_markdown)]
//! Regression tests for backlog #13: graph/MATCH REST handlers must surface
//! the canonical `VELES-XXX` error codes and correct 4xx statuses (via
//! `auto_core_error_response`) instead of invented codes / blanket-500s.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::{create_graph_collection, create_graph_node, create_test_app};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

async fn body_json(response: axum::response::Response) -> Value {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    serde_json::from_slice(&body).expect("valid JSON")
}

/// POST /match to a collection that does not exist must return 404 with the
/// canonical `VELES-002 CollectionNotFound` code (not `COLLECTION_NOT_FOUND`).
#[tokio::test]
async fn test_match_missing_collection_returns_veles_002() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ghost/match")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "query": "MATCH (n) RETURN n" }).to_string(),
                ))
                .expect("build request"),
        )
        .await
        .expect("request");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let json = body_json(response).await;
    assert_eq!(json["code"], "VELES-002");
}

/// POST /match whose WHERE references an unbound `$v` parameter must surface
/// the core `Error::QueryParameter` code (`VELES-038`) with a 400 status —
/// not a blanket 500 / invented `EXECUTION_ERROR`, and not the `VELES-010` of
/// a malformed statement. A request `vector` plus a seeded node routes
/// through `execute_match_with_similarity`, whose WHERE evaluation resolves
/// `$v` and fails deterministically when it is absent.
#[tokio::test]
async fn test_match_missing_param_returns_veles_038() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);
    seed_vector_node(&app).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/people/match")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "MATCH (a:Person) WHERE similarity(a.vec, $v) > 0.1 RETURN a",
                        "vector": [1.0, 0.0, 0.0, 0.0]
                    })
                    .to_string(),
                ))
                .expect("build request"),
        )
        .await
        .expect("request");

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "missing bind-param is a client error (400), not a server 500"
    );
    let json = body_json(response).await;
    assert_eq!(json["code"], "VELES-038", "{json}");
}

/// The VelesQL endpoints answer a parameter failure with their own code,
/// `VELESQL_PARAMETER_ERROR`, naming the parameter in `details` — not the
/// endpoint's catch-all `VELESQL_EXECUTION_ERROR`, which a client could only
/// tell apart by reading the message. Status `422`, as every caller error on
/// `/query`. Both a missing parameter and a mistyped one take it.
#[tokio::test]
async fn test_query_parameter_failure_answers_velesql_parameter_error() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);
    seed_vector_node(&app).await;

    for params in [json!({}), json!({ "v": "not a vector" })] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/query")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "query": "SELECT * FROM people WHERE vector NEAR $v LIMIT 3",
                            "params": params
                        })
                        .to_string(),
                    ))
                    .expect("build request"),
            )
            .await
            .expect("request");

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let json = body_json(response).await;
        assert_eq!(json["error"]["code"], "VELESQL_PARAMETER_ERROR", "{json}");
        assert_eq!(json["error"]["details"]["parameter"], "v", "{json}");
        assert!(
            json["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("[VELES-038]"),
            "{json}"
        );
    }
}

/// An `ORDER BY` MATCH cannot sort by is refused with the same validation
/// code (`V015`) on `/collections/{name}/match`, which receives a bare MATCH
/// clause, as on `/query`, which validates the whole statement — one rule, one
/// answer — and before any traversal, not as an execution failure.
#[tokio::test]
async fn test_match_unsupported_order_by_is_refused_with_v015_on_match_and_query() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);
    seed_vector_node(&app).await;
    let query = "MATCH (a:Person) RETURN a.name ORDER BY a LIMIT 3";
    let post = |uri: &str, body: Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("build request")
    };

    let response = app
        .clone()
        .oneshot(post("/collections/people/match", json!({ "query": query })))
        .await
        .expect("request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let json = body_json(response).await;
    assert_eq!(json["code"], "VELES-010", "{json}");
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("[V015]"),
        "{json}"
    );

    let response = app
        .oneshot(post(
            "/query",
            json!({ "query": query, "collection": "people" }),
        ))
        .await
        .expect("request");
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let json = body_json(response).await;
    assert!(json.to_string().contains("[V015]"), "{json}");
    assert!(
        json.to_string().contains("VELESQL_VALIDATION_ERROR"),
        "{json}"
    );
}

/// Creates a `people` vector collection with one labeled `Person` node so the
/// `/match` similarity WHERE path has a candidate to evaluate.
async fn seed_vector_node(app: &axum::Router) {
    let create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "name": "people", "dimension": 4, "metric": "cosine" }).to_string(),
                ))
                .expect("build create request"),
        )
        .await
        .expect("create request");
    assert_eq!(create.status(), StatusCode::CREATED);

    let upsert = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/people/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [{
                            "id": 1,
                            "vector": [1.0, 0.0, 0.0, 0.0],
                            "payload": { "_labels": ["Person"], "vec": [1.0, 0.0, 0.0, 0.0] }
                        }]
                    })
                    .to_string(),
                ))
                .expect("build upsert request"),
        )
        .await
        .expect("upsert request");
    assert_eq!(upsert.status(), StatusCode::OK);
}

/// Adding an edge whose ID already exists must return 409 Conflict with the
/// canonical `VELES-019 EdgeExists` code (not a generic 500 string).
#[tokio::test]
async fn test_duplicate_edge_returns_veles_019() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "social").await;
    create_graph_node(&app, "social", 10).await;
    create_graph_node(&app, "social", 20).await;

    let edge = json!({
        "id": 1,
        "source": 10,
        "target": 20,
        "label": "KNOWS"
    });

    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/social/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(edge.to_string()))
                .expect("build request"),
        )
        .await
        .expect("request");
    assert_eq!(first.status(), StatusCode::CREATED);

    let dup = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/social/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(edge.to_string()))
                .expect("build request"),
        )
        .await
        .expect("request");

    assert_eq!(dup.status(), StatusCode::CONFLICT);
    let json = body_json(dup).await;
    assert_eq!(json["code"], "VELES-019");
}

/// `/match` answers what `/query` answers: a metadata-only collection exists
/// and holds no graph node, so nothing matches, and a statement that cannot
/// run is refused before the collection is looked up.
#[tokio::test]
async fn test_match_answers_as_query_does_on_what_it_cannot_walk() {
    let temp_dir = TempDir::new().expect("temp dir");
    let app = create_test_app(&temp_dir);
    let send = |uri: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("POST")
                .uri(uri)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("build request");
            let response = app.oneshot(request).await.expect("request");
            (response.status(), body_json(response).await)
        }
    };
    let notes = json!({"collection_type": "metadata_only", "name": "notes"});
    let (status, answer) = send("/collections", notes).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");

    let all = json!({"query": "MATCH (n) RETURN n LIMIT 5"});
    let (status, answer) = send("/collections/notes/match", all).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["count"], 0, "{answer}");
    let on_query = json!({"query": "MATCH (n) RETURN n LIMIT 5", "collection": "notes"});
    let (status, answer) = send("/query", on_query).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"], json!([]), "{answer}");

    let scored = json!({"query": "MATCH (n) RETURN n LIMIT 5", "vector": [1.0, 0.0]});
    let (status, answer) = send("/collections/notes/match", scored).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], "VELES-015", "{answer}");

    // A parameter is looked at when the statement runs, on a collection.
    let unbound = json!({"query": "MATCH (n) WHERE n.rank = $x RETURN n LIMIT 5"});
    let (status, answer) = send("/collections/ghost/match", unbound).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");

    let select = json!({"query": "SELECT * FROM ghost LIMIT 5"});
    let (status, answer) = send("/collections/ghost/match", select).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
}
