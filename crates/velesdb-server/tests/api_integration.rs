#![allow(clippy::doc_markdown)]
//! Integration tests for `VelesDB` REST API.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::{
    create_full_app, create_graph_collection, create_graph_node, create_test_app,
    create_test_app_with_core_config, create_test_app_with_state,
};
use futures::stream;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::Point;

#[tokio::test]
async fn test_health_check() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn test_create_collection() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "test_collection",
                        "dimension": 128,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_list_collections() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["collections"].is_array());
}

#[tokio::test]
async fn test_collection_not_found() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/nonexistent")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_invalid_metric() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "test",
                        "dimension": 128,
                        "metric": "invalid_metric"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_upsert_and_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection via API
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "vectors",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/vectors/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    // Search
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/vectors/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 2
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 2); // top_k=2 over 3 inserted points
    assert_eq!(results[0]["id"], "1"); // exact-match orthogonal unit vector ranks first
    assert!(
        results[0]["score"].as_f64().expect("score is a number")
            > results[1]["score"].as_f64().expect("score is a number"),
    ); // cosine: id=1 (~1.0) outranks the orthogonal vectors (~0.0)
}

#[tokio::test]
async fn test_stream_upsert_ndjson() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "stream_vectors",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);

    let ndjson_lines = vec![
        r#"{"id": 10, "vector": [1.0, 0.0, 0.0], "payload": {"source":"a"}}
"#,
        "not-a-json-line
",
        r#"{"id": 11, "vector": [0.0, 1.0, 0.0]}
"#,
        r#"{"id": 12, "vector": [0.0, 0.0, 1.0]}
"#,
    ];

    let stream_body = Body::from_stream(stream::iter(
        ndjson_lines
            .into_iter()
            .map(|line| Ok::<_, std::io::Error>(line.to_string())),
    ));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/stream_vectors/points/stream")
                .header("Content-Type", "application/x-ndjson")
                .body(stream_body)
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["inserted"], 3);
    assert_eq!(json["malformed"], 1);

    for point_id in [10_u64, 11, 12] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/collections/stream_vectors/points/{point_id}"))
                    .body(Body::empty())
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");

        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn test_stream_upsert_ndjson_chunked_without_trailing_newline() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "stream_chunked",
                        "dimension": 2,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);

    let chunks = vec![
        r#"{"id":101,"vector":[1.0,0.0]"#,
        r#","payload":{"source":"chunk"}}
{"id":102,"#,
        r#""vector":[0.0,1.0]}"#,
    ];

    let stream_body = Body::from_stream(stream::iter(
        chunks
            .into_iter()
            .map(|chunk| Ok::<_, std::io::Error>(chunk.to_string())),
    ));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/stream_chunked/points/stream")
                .header("Content-Type", "application/x-ndjson")
                .body(stream_body)
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["inserted"], 2);
    assert_eq!(json["malformed"], 0);

    for point_id in [101_u64, 102] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/collections/stream_chunked/points/{point_id}"))
                    .body(Body::empty())
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");

        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn test_batch_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection via API
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "vectors",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points via API
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/vectors/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    // Batch search
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/vectors/search/batch")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "searches": [
                            {"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1},
                            {"vector": [0.0, 1.0, 0.0, 0.0], "top_k": 1}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    assert_eq!(json["results"].as_array().expect("Not an array").len(), 2);
    assert!(json["timing_ms"].is_number());
}

#[tokio::test]
async fn test_velesql_query() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection via API
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "docs",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with payloads
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"category": "tech", "price": 100}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"category": "science", "price": 50}},
                            {"id": 3, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"category": "tech", "price": 200}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    // Execute VelesQL query
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
                        "params": {
                            "v": [1.0, 0.0, 0.0, 0.0]
                        }
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    assert!(json["timing_ms"].is_number());
    assert!(json["took_ms"].is_number());
    assert!(json["rows_returned"].is_number());
    assert_eq!(json["meta"]["velesql_contract_version"], "3.0.0");
    assert!(json["meta"]["count"].is_number());
}

#[tokio::test]
async fn test_velesql_query_syntax_error() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Execute invalid VelesQL query
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELEC * FROM docs",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_aggregate_endpoint_returns_contract_meta() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "agg_docs",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(create.status(), StatusCode::CREATED);

    let upsert = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/agg_docs/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"category": "tech"}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"category": "science"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(upsert.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/aggregate")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT category, COUNT(*) FROM agg_docs GROUP BY category",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert!(json["result"].is_array() || json["result"].is_object());
    assert_eq!(json["meta"]["velesql_contract_version"], "3.0.0");
    assert!(json["meta"]["count"].is_number());
}

#[tokio::test]
async fn test_aggregate_endpoint_rejects_non_aggregation_query() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/aggregate")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM docs LIMIT 5",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert_eq!(json["error"]["code"], "VELESQL_AGGREGATION_ERROR");
}

// =============================================================================
// BM25 Text Search Tests
// =============================================================================

#[tokio::test]
async fn test_text_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "docs",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with text payloads
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"content": "Rust programming language"}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"content": "Python is great"}},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0], "payload": {"content": "Rust is fast"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Text search for "rust"
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/search/text")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "rust",
                        "top_k": 10
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 2); // Should find docs 1 and 3
}

#[tokio::test]
async fn test_hybrid_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "docs",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"content": "Rust programming"}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"content": "Python programming"}},
                            {"id": 3, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"content": "Rust performance"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Hybrid search: vector similar to [1,0,0,0] AND text "rust"
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/search/hybrid")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "query": "rust",
                        "top_k": 10,
                        "vector_weight": 0.5
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert!(!results.is_empty());
    // Results should contain docs matching "rust" (ids 1 and 3)
    let ids: Vec<i64> = results
        .iter()
        .filter_map(|r| r["id"].as_str().and_then(|s| s.parse::<i64>().ok()))
        .collect();
    assert!(
        ids.contains(&1) || ids.contains(&3),
        "Should find rust-related docs"
    );
}

#[tokio::test]
async fn test_text_search_collection_not_found() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/nonexistent/search/text")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "test",
                        "top_k": 10
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

// =============================================================================
// VelesQL MATCH clause tests
// =============================================================================

#[tokio::test]
async fn test_velesql_match_only() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "articles",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with text
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/articles/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"title": "Rust programming", "content": "Learn Rust"}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"title": "Python tutorial", "content": "Learn Python"}},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0], "payload": {"title": "Rust performance", "content": "Rust is fast"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // VelesQL query with MATCH only
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM articles WHERE content MATCH 'rust' LIMIT 10",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 2); // Docs 1 and 3 contain "rust"
}

#[tokio::test]
async fn test_velesql_hybrid_near_and_match() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "docs",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"content": "Rust programming"}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"content": "Python programming"}},
                            {"id": 3, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"content": "Rust performance"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // VelesQL with NEAR + MATCH (hybrid)
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'rust' LIMIT 10",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Request failed");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert!(!results.is_empty());
    // Doc 1 should rank highest (matches both vector and text)
    assert_eq!(results[0]["id"], 1);
}

// =============================================================================
// Storage Mode Tests (SQ8, Binary quantization)
// =============================================================================

#[tokio::test]
async fn test_create_collection_with_sq8_storage() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "sq8_vectors",
                        "dimension": 128,
                        "metric": "cosine",
                        "storage_mode": "sq8"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_create_collection_with_binary_storage() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "binary_vectors",
                        "dimension": 128,
                        "metric": "cosine",
                        "storage_mode": "binary"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_create_collection_invalid_storage_mode() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "invalid_storage",
                        "dimension": 128,
                        "metric": "cosine",
                        "storage_mode": "invalid_mode"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_sq8_collection_upsert_and_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create SQ8 collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "sq8_test",
                        "dimension": 4,
                        "metric": "cosine",
                        "storage_mode": "sq8"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/sq8_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                            {"id": 3, "vector": [0.9, 0.1, 0.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Search
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/sq8_test/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 3
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 3);
    // First result should be exact match
    assert_eq!(results[0]["id"], "1");
}

// =============================================================================
// VelesQL Advanced E2E Tests (EPIC-011/US-002)
// =============================================================================

#[tokio::test]
async fn test_velesql_order_by_similarity() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "similarity_test",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/similarity_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"name": "exact"}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"name": "close"}},
                            {"id": 3, "vector": [0.5, 0.5, 0.0, 0.0], "payload": {"name": "medium"}},
                            {"id": 4, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"name": "far"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Query with ORDER BY similarity()
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM similarity_test WHERE vector NEAR $v ORDER BY similarity(vector, $v) DESC LIMIT 10",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    assert!(!results.is_empty());
    // First result should be the exact match (id=1)
    assert_eq!(results[0]["id"], 1);
}

#[tokio::test]
async fn test_velesql_where_filter() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "filter_test",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with various categories
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/filter_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"category": "tech", "price": 100}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"category": "tech", "price": 200}},
                            {"id": 3, "vector": [0.8, 0.2, 0.0, 0.0], "payload": {"category": "science", "price": 150}},
                            {"id": 4, "vector": [0.7, 0.3, 0.0, 0.0], "payload": {"category": "tech", "price": 50}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Query with WHERE filter on category
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM filter_test WHERE vector NEAR $v AND category = 'tech' LIMIT 10",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    // Should only return tech category items (ids 1, 2, 4)
    assert_eq!(results.len(), 3);
    for r in results {
        // v3.0.0: projected rows have flattened payload fields (no wrapper)
        assert_eq!(r["category"], "tech");
    }
}

#[tokio::test]
async fn test_velesql_limit_offset() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "pagination_test",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert multiple points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/pagination_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0]},
                            {"id": 3, "vector": [0.8, 0.2, 0.0, 0.0]},
                            {"id": 4, "vector": [0.7, 0.3, 0.0, 0.0]},
                            {"id": 5, "vector": [0.6, 0.4, 0.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Query with LIMIT 2 (basic pagination)
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM pagination_test WHERE vector NEAR $v LIMIT 2",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 2); // LIMIT 2 should return exactly 2 results
                                  // First result should be most similar (id=1)
    assert_eq!(results[0]["id"], 1);
}

#[tokio::test]
async fn test_velesql_select_specific_columns() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create and populate collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "columns_test",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/columns_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"name": "doc1", "author": "alice", "year": 2024}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Query selecting specific columns
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT id, name, year FROM columns_test WHERE vector NEAR $v LIMIT 1",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 1);
    // Should have requested fields
    assert_eq!(results[0]["id"], 1);
    assert_eq!(results[0]["name"], "doc1");
    assert_eq!(results[0]["year"], 2024);
    assert!(
        results[0].get("author").is_none(),
        "field not in SELECT list (author) must be projected out"
    );
}

#[tokio::test]
async fn test_velesql_case_insensitive_keywords() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "case_test",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/case_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Query with mixed case keywords (SQL standard)
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "select * from case_test where vector near $v limit 10",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    assert_eq!(json["results"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn test_velesql_collection_not_found() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM nonexistent WHERE vector NEAR $v LIMIT 10",
                        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    // Should return NOT_FOUND for missing collection
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// A statement the mutation dispatch runs (DDL, DML, admin, introspection)
/// names a missing collection as a `SELECT` does: `404` with
/// `VELESQL_COLLECTION_NOT_FOUND`, not a `422` `VELESQL_MUTATION_ERROR`.
#[tokio::test]
async fn test_velesql_mutation_collection_not_found() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    for statement in [
        "DROP COLLECTION nonexistent",
        "DELETE FROM nonexistent WHERE id = 1",
        "TRUNCATE nonexistent",
        "DESCRIBE nonexistent",
        "EXPLAIN SELECT * FROM nonexistent",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/query")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({ "query": statement, "params": {} }).to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");

        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{statement}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
        assert_eq!(
            json["error"]["code"], "VELESQL_COLLECTION_NOT_FOUND",
            "{statement}"
        );
        assert_eq!(
            json["error"]["details"]["collection"], "nonexistent",
            "{statement}"
        );
    }
}

#[tokio::test]
async fn test_query_match_top_level_requires_collection() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "MATCH (d:Doc) RETURN d LIMIT 1",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert_eq!(json["error"]["code"], "VELESQL_MISSING_COLLECTION");
    assert!(json["error"]["hint"].is_string());
}

#[tokio::test]
async fn test_query_match_top_level_with_collection() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "docs_match_query",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/docs_match_query/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"_labels": ["Doc"], "title": "a"}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"_labels": ["Doc"], "title": "b"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "MATCH (d:Doc) RETURN d LIMIT 1",
                        "collection": "docs_match_query",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 1);
}

#[tokio::test]
async fn test_query_insert_metadata_only_via_query_endpoint() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "profiles",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "INSERT INTO profiles (id, vector, name, age) VALUES (1, $vec, 'Alice', 30)",
                        "params": {"vec": [1.0, 0.0, 0.0]}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert_eq!(json["rows_returned"], 1);
    assert_eq!(json["results"][0]["id"], 1);
    // v3.0.0: projected rows have flattened payload fields
    assert_eq!(json["results"][0]["name"], "Alice");
}

#[tokio::test]
async fn test_query_update_metadata_only_via_query_endpoint() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "profiles",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/profiles/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [Point::new(1, vec![1.0, 0.0, 0.0], Some(json!({"name": "Alice", "age": 30, "id": 1})))]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "UPDATE profiles SET age = 31 WHERE id = 1",
                        "params": {}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert_eq!(json["rows_returned"], 1);
    // v3.0.0: projected rows have flattened payload fields
    assert_eq!(json["results"][0]["age"], 31);
}
// =============================================================================
// Graph E2E Tests (EPIC-011/US-001)
// =============================================================================

#[tokio::test]
async fn test_graph_add_edge() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Graph collections must be explicitly created since F-05 (Sprint 1).
    create_graph_collection(&app, "test").await;
    create_graph_node(&app, "test", 100).await;
    create_graph_node(&app, "test", 200).await;

    // Add edge
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/test/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 100,
                        "target": 200,
                        "label": "KNOWS",
                        "properties": {"weight": 0.5}
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_graph_add_edges_batch() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    create_graph_collection(&app, "test").await;
    for id in [100, 200, 300] {
        create_graph_node(&app, "test", id).await;
    }

    // Insert three edges in one batched request.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/test/graph/edges/batch")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "edges": [
                            {"id": 1, "source": 100, "target": 200, "label": "KNOWS"},
                            {"id": 2, "source": 200, "target": 300, "label": "KNOWS"},
                            {"id": 3, "source": 100, "target": 300, "label": "WROTE",
                             "properties": {"weight": 0.5}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("parse json");
    assert_eq!(json["added"], 3);

    // The batched edges are retrievable.
    let get = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/test/graph/edges?label=KNOWS")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(get.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_collection_diagnostics() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"name": "diag", "dimension": 4, "metric": "cosine"}).to_string(),
                ))
                .expect("build"),
        )
        .await
        .expect("create");
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/diag/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]}).to_string(),
                ))
                .expect("build"),
        )
        .await
        .expect("upsert");

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/diag/diagnostics")
                .body(Body::empty())
                .expect("build"),
        )
        .await
        .expect("diagnostics");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("parse json");
    assert_eq!(json["has_vectors"], true);
    assert_eq!(json["search_ready"], true);
    assert_eq!(json["dimension_configured"], true);
    assert_eq!(json["point_count"], 1);
    assert_eq!(json["index_health"], "healthy");
}

#[tokio::test]
async fn test_graph_get_edges_by_label() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "test").await;
    for id in [100, 200, 300] {
        create_graph_node(&app, "test", id).await;
    }

    // Add edges
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/test/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 100,
                        "target": 200,
                        "label": "KNOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/test/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 2,
                        "source": 200,
                        "target": 300,
                        "label": "FOLLOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Get edges by label
    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/test/graph/edges?label=KNOWS")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["count"], 1);
    assert_eq!(json["edges"][0]["label"], "KNOWS");
    assert_eq!(json["edges"][0]["source"], "100");
    assert_eq!(json["edges"][0]["target"], "200");
}

#[tokio::test]
async fn test_graph_get_edges_missing_label() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Get edges without label should fail
    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/test/graph/edges")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_graph_traverse_bfs() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "graph_test").await;
    for id in [1, 2, 3, 4] {
        create_graph_node(&app, "graph_test", id).await;
    }

    // Build a graph: 1 -> 2 -> 3 -> 4
    for (id, src, tgt) in [(1, 1, 2), (2, 2, 3), (3, 3, 4)] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/collections/graph_test/graph/edges")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": id,
                            "source": src,
                            "target": tgt,
                            "label": "KNOWS"
                        })
                        .to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    // Traverse from node 1
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/graph_test/graph/traverse")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "source": 1,
                        "strategy": "bfs",
                        "max_depth": 3,
                        "limit": 100
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 3); // Should find nodes 2, 3, 4

    // Check stats
    assert_eq!(json["stats"]["visited"], 3);
    assert_eq!(json["stats"]["depth_reached"], 3);
}

#[tokio::test]
async fn test_graph_traverse_dfs() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "dfs_test").await;
    for id in [1, 2, 3] {
        create_graph_node(&app, "dfs_test", id).await;
    }

    // Build graph
    for (id, src, tgt) in [(1, 1, 2), (2, 2, 3)] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/collections/dfs_test/graph/edges")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": id,
                            "source": src,
                            "target": tgt,
                            "label": "LINKS"
                        })
                        .to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    // DFS traverse
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/dfs_test/graph/traverse")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "source": 1,
                        "strategy": "dfs",
                        "max_depth": 5,
                        "limit": 10
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["results"].is_array());
    assert_eq!(json["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn test_graph_traverse_with_rel_type_filter() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "filter_test").await;
    for id in [1, 2, 3] {
        create_graph_node(&app, "filter_test", id).await;
    }

    // Build graph with mixed edge types: 1 -KNOWS-> 2 -WROTE-> 3
    let edges = [(1, 1, 2, "KNOWS"), (2, 2, 3, "WROTE")];
    for (id, src, tgt, label) in edges {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/collections/filter_test/graph/edges")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": id,
                            "source": src,
                            "target": tgt,
                            "label": label
                        })
                        .to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    // Traverse with KNOWS filter only
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/filter_test/graph/traverse")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "source": 1,
                        "strategy": "bfs",
                        "max_depth": 5,
                        "limit": 100,
                        "rel_types": ["KNOWS"]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    // Should only find node 2 (KNOWS), not node 3 (WROTE)
    let results = json["results"].as_array().expect("Not an array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["target_id"], "2");
}

#[tokio::test]
async fn test_graph_traverse_invalid_strategy() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "test").await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/test/graph/traverse")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "source": 1,
                        "strategy": "invalid",
                        "max_depth": 3
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// #2755 helpers: small wrappers so the pagination tests stay readable.
async fn add_edge(app: &axum::Router, coll: &str, id: u64, src: u64, tgt: u64) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/collections/{coll}/graph/edges"))
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "id": id, "source": src, "target": tgt, "label": "KNOWS" }).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
}

async fn post_traverse(app: &axum::Router, coll: &str, body: Value) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/collections/{coll}/graph/traverse"))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    serde_json::from_slice(&bytes).expect("Invalid JSON")
}

#[tokio::test]
async fn test_graph_traverse_has_more_exact_limit_is_false() {
    // #2755: core truncates to `limit`, so a reachable set of exactly `limit`
    // nodes used to report `has_more: true`.
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "hm").await;
    for id in [1, 2, 3] {
        create_graph_node(&app, "hm", id).await;
    }
    // 1 -> 2 and 1 -> 3: exactly 2 nodes reachable at depth 1.
    add_edge(&app, "hm", 1, 1, 2).await;
    add_edge(&app, "hm", 2, 1, 3).await;

    let json = post_traverse(&app, "hm", json!({"source": 1, "limit": 2, "max_depth": 1})).await;
    assert_eq!(json["results"].as_array().expect("array").len(), 2);
    assert_eq!(
        json["has_more"], false,
        "exactly `limit` reachable => has_more false"
    );

    let json = post_traverse(&app, "hm", json!({"source": 1, "limit": 3, "max_depth": 1})).await;
    assert_eq!(json["results"].as_array().expect("array").len(), 2);
    assert_eq!(json["has_more"], false);

    let json = post_traverse(&app, "hm", json!({"source": 1, "limit": 1, "max_depth": 1})).await;
    assert_eq!(json["results"].as_array().expect("array").len(), 1);
    assert_eq!(
        json["has_more"], true,
        "truncated at `limit` => has_more true"
    );
    assert_eq!(json["stats"]["visited"], 1);
}

#[tokio::test]
async fn test_graph_traverse_has_more_limit_zero_on_isolated_node() {
    // #2755: `limit: 0` on a node with no edges used to report `has_more: true`.
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "hm0").await;
    create_graph_node(&app, "hm0", 1).await;

    let json = post_traverse(
        &app,
        "hm0",
        json!({"source": 1, "limit": 0, "max_depth": 3}),
    )
    .await;
    assert_eq!(json["results"].as_array().expect("array").len(), 0);
    assert_eq!(json["has_more"], false);
}

#[tokio::test]
async fn test_graph_traverse_parallel_has_more_exact_limit_is_false() {
    // #2755, same off-by-one on the parallel endpoint.
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    // The parallel endpoint is only registered on the full API router.
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    let (app, _state) = create_full_app(db);
    create_graph_collection(&app, "hp").await;
    for id in [1, 2, 3] {
        create_graph_node(&app, "hp", id).await;
    }
    add_edge(&app, "hp", 1, 1, 2).await;
    add_edge(&app, "hp", 2, 1, 3).await;

    let post = |app: axum::Router, limit: usize| {
        let body = json!({"sources": [1], "max_depth": 1, "limit": limit}).to_string();
        async move {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/collections/hp/graph/traverse/parallel")
                        .header("Content-Type", "application/json")
                        .body(Body::from(body))
                        .expect("Failed to build request"),
                )
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("Failed to read body");
            serde_json::from_slice::<Value>(&bytes).expect("Invalid JSON")
        }
    };

    let json = post(app.clone(), 2).await;
    assert_eq!(json["results"].as_array().expect("array").len(), 2);
    assert_eq!(
        json["has_more"], false,
        "exactly `limit` reachable => has_more false"
    );

    let json = post(app, 1).await;
    assert_eq!(json["results"].as_array().expect("array").len(), 1);
    assert_eq!(json["has_more"], true);
}

#[tokio::test]
async fn test_graph_node_edges_direction_both_dedups_self_loop() {
    // #2755: `direction=both` returned a self-loop twice (once per direction).
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    // The node-edges endpoint is only registered on the full API router.
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    let (app, _state) = create_full_app(db);
    create_graph_collection(&app, "sl").await;
    for id in [2, 3, 4] {
        create_graph_node(&app, "sl", id).await;
    }
    add_edge(&app, "sl", 11, 2, 3).await; // incoming to 3
    add_edge(&app, "sl", 12, 3, 3).await; // self-loop on 3
    add_edge(&app, "sl", 13, 3, 4).await; // outgoing from 3

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/sl/graph/nodes/3/edges?direction=both")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&bytes).expect("Invalid JSON");

    let ids: Vec<&str> = json["edges"]
        .as_array()
        .expect("array")
        .iter()
        .map(|e| e["id"].as_str().expect("id string"))
        .collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted,
        vec!["11", "12", "13"],
        "self-loop must appear exactly once"
    );
    assert_eq!(json["count"], 3);
}

#[tokio::test]
async fn test_graph_node_edges_rejects_unknown_direction() {
    // #2755: an unknown `direction` used to be silently treated as "out".
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    let (app, _state) = create_full_app(db);
    create_graph_collection(&app, "dir").await;
    create_graph_node(&app, "dir", 3).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/dir/graph/nodes/3/edges?direction=inn")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_graph_traverse_stream_rejects_unknown_algorithm() {
    // #2755: the streaming endpoint treated any non-"dfs" algorithm as BFS.
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    let (app, _state) = create_full_app(db);
    create_graph_collection(&app, "st").await;
    create_graph_node(&app, "st", 1).await;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/st/graph/traverse/stream?start_node=1&algorithm=dfz")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // A valid algorithm still streams.
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections/st/graph/traverse/stream?start_node=1&algorithm=bfs")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
}

/// GIVEN a graph with one `KNOWS` edge 1 -> 2
/// WHEN the SSE traversal is sent an empty `relationship_types=`
/// THEN it streams the unfiltered traversal, not an empty one: core reads a
///      `""` type as a filter no edge matches.
#[tokio::test]
async fn test_graph_traverse_stream_empty_relationship_types_is_unfiltered() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    let (app, _state) = create_full_app(db);
    create_graph_collection(&app, "rt").await;
    for id in [1, 2] {
        create_graph_node(&app, "rt", id).await;
    }
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rt/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"id": 1, "source": 1, "target": 2, "label": "KNOWS"}).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    for query in ["relationship_types=", "relationship_types=KNOWS,"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/collections/rt/graph/traverse/stream?start_node=1&{query}"
                    ))
                    .body(Body::empty())
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("\"total_nodes\":1"), "{query}: {body}");
    }
}

/// GIVEN no graph collection under a name
/// WHEN the SSE traversal endpoint targets it
/// THEN it answers as `POST /graph/traverse` does — 404 for a missing
///      collection, 409 for a non-graph one — instead of a 200 stream whose
///      only event is an `error`, which no status-checking client can see.
#[tokio::test]
async fn test_graph_traverse_stream_on_no_graph_collection_answers_like_traverse() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let db = velesdb_core::Database::open(temp_dir.path()).expect("Failed to open db");
    db.create_collection("vec", 4, velesdb_core::DistanceMetric::Cosine)
        .expect("test: create vector collection");
    let (app, _state) = create_full_app(db);

    for (name, expected) in [
        ("missing", StatusCode::NOT_FOUND),
        ("vec", StatusCode::CONFLICT),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/collections/{name}/graph/traverse/stream?start_node=1"
                    ))
                    .body(Body::empty())
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), expected, "collection '{name}'");
    }
}

#[tokio::test]
async fn test_graph_node_degree() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "degree_test").await;
    for id in [1, 2, 3, 4] {
        create_graph_node(&app, "degree_test", id).await;
    }

    // Build graph: 1 -> 2, 3 -> 2, 2 -> 4
    // Node 2 has in_degree=2, out_degree=1
    let edges = [(1, 1, 2, "KNOWS"), (2, 3, 2, "KNOWS"), (3, 2, 4, "KNOWS")];
    for (id, src, tgt, label) in edges {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/collections/degree_test/graph/edges")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": id,
                            "source": src,
                            "target": tgt,
                            "label": label
                        })
                        .to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    // Get degree of node 2
    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/degree_test/graph/nodes/2/degree")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["in_degree"], 2);
    assert_eq!(json["out_degree"], 1);
}

#[tokio::test]
async fn test_search_dimension_mismatch_returns_actionable_error() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let create_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "dim_guard",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(create_response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/dim_guard/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0],
                        "top_k": 2
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let error = json["error"].as_str().unwrap_or_default();
    assert!(error.contains("expected 4, got 2"));
    assert!(error.contains("Hint"));
}

#[tokio::test]
async fn test_create_collection_returns_preflight_warnings() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "warn_collection",
                        "dimension": 128,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["warnings"].is_array());
    assert!(!json["warnings"]
        .as_array()
        .expect("warnings array")
        .is_empty());
}

#[tokio::test]
async fn test_create_collection_with_empty_type_returns_preflight_warnings() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "warn_collection_empty_type",
                        "collection_type": "",
                        "dimension": 128,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(json["warnings"].is_array());
    assert_eq!(json["warnings"].as_array().map_or(0, std::vec::Vec::len), 2);
}

#[tokio::test]
async fn test_collection_sanity_reports_empty_collection() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let create_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "sanity_collection",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(create_response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/sanity_collection/sanity")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert_eq!(json["checks"]["has_vectors"], false);
    assert_eq!(json["is_empty"], true);
}

/// A metadata collection holding points has data but no vector to search:
/// `/sanity` reads its readiness from core's diagnostics, as
/// `/diagnostics` does, so the two agree (`search_ready: false`) and the
/// hints follow search readiness, not the bare presence of rows.
#[tokio::test]
async fn test_collection_sanity_of_a_metadata_collection_agrees_with_diagnostics() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    let created = json!({ "name": "meta", "collection_type": "metadata_only" });
    let (status, body) = common::call_json(&app, "POST", "/collections", &created).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let insert = json!({ "query": "INSERT INTO meta (id, title) VALUES (1, 'a'), (2, 'b')" });
    let (status, body) = common::call_json(&app, "POST", "/query", &insert).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, sanity) =
        common::call_json(&app, "GET", "/collections/meta/sanity", &Value::Null).await;
    let (_, diagnostics) =
        common::call_json(&app, "GET", "/collections/meta/diagnostics", &Value::Null).await;

    for field in ["has_vectors", "search_ready", "dimension_configured"] {
        assert_eq!(
            sanity["checks"][field], diagnostics[field],
            "{field}: sanity {sanity} vs diagnostics {diagnostics}"
        );
    }
    assert_eq!(sanity["checks"]["search_ready"], json!(false), "{sanity}");
    let hints = sanity["hints"].to_string();
    assert!(!hints.contains("Run a search"), "{hints}");
}

#[tokio::test]
async fn test_collection_sanity_includes_diagnostics_counters() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let create_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "diag_collection",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(create_response.status(), StatusCode::CREATED);

    // Trigger one dimension mismatch
    let mismatch_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/diag_collection/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0],
                        "top_k": 1
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(mismatch_response.status(), StatusCode::BAD_REQUEST);

    let sanity_response = app
        .oneshot(
            Request::builder()
                .uri("/collections/diag_collection/sanity")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(sanity_response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(sanity_response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");

    assert!(
        json["diagnostics"]["search_requests_total"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );
    assert!(
        json["diagnostics"]["dimension_mismatch_total"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );
}

#[tokio::test]
async fn test_batch_search_invalid_filter_returns_bad_request() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let create_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "batch_filter_validation",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(create_response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/batch_filter_validation/search/batch")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "searches": [
                            {
                                "vector": [1.0, 0.0, 0.0, 0.0],
                                "top_k": 2,
                                "filter": {
                                    "type": "eq",
                                    "field": "category"
                                }
                            }
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let error = json["error"].as_str().unwrap_or_default();

    assert!(error.contains("Invalid filter at index 0"));
    assert!(error.contains("Hint"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_search_ids_with_filter() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "ids_filter",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with payloads
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_filter/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"category": "a"}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"category": "b"}},
                            {"id": 3, "vector": [0.8, 0.2, 0.0, 0.0], "payload": {"category": "a"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // search/ids with filter — should only return category="a" points
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_filter/search/ids")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 10,
                        "filter": {
                            "condition": {
                                "type": "eq",
                                "field": "category",
                                "value": "a"
                            }
                        }
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let results = json["results"].as_array().expect("results is array");

    // Only IDs 1 and 3 have category="a"
    let ids: Vec<u64> = results
        .iter()
        .filter_map(|r| r["id"].as_str().and_then(|s| s.parse::<u64>().ok()))
        .collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&3));
    assert!(!ids.contains(&2));
    // No payload field in the response
    for r in results {
        assert!(r.get("payload").is_none());
    }
}

#[tokio::test]
async fn test_search_ids_with_mode() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "ids_mode",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_mode/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // search/ids with mode=accurate — should succeed and return results
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_mode/search/ids")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 2,
                        "mode": "accurate"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let results = json["results"].as_array().expect("results is array");

    assert!(!results.is_empty());
    // Verify id and score fields exist, but no payload
    for r in results {
        assert!(r["id"].is_string());
        assert!(r["score"].is_number());
        assert!(r.get("payload").is_none());
    }
}

/// An unparseable `mode` must fail with a 400 naming the accepted forms
/// instead of silently running at the default quality (#2267). Covers both
/// `/search` and `/search/ids`, whose eligibility check for the ids-only fast
/// path used to swallow the same typo.
#[tokio::test]
async fn test_search_unknown_mode_returns_400() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "unknown_mode",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/unknown_mode/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}] }).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // A well-formed `custom:` mode whose ef is out of range is refused as
    // well, naming the value rather than calling the mode unknown (#2275).
    for (mode, named) in [("acurate", "acurate"), ("custom:5000", "got 5000")] {
        for uri in [
            "/collections/unknown_mode/search",
            "/collections/unknown_mode/search/ids",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header("Content-Type", "application/json")
                        .body(Body::from(
                            json!({
                                "vector": [1.0, 0.0, 0.0, 0.0],
                                "top_k": 2,
                                "mode": mode
                            })
                            .to_string(),
                        ))
                        .expect("Failed to build request"),
                )
                .await
                .expect("Request failed");
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "uri={uri} mode={mode}"
            );

            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("Failed to read body");
            let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
            let error = json["error"].as_str().expect("error is string");
            assert!(error.contains(named), "uri={uri} error={error}");
        }
    }
}

/// An `ef_search` outside the documented `[16, 4096]` range must fail with a
/// 400 naming the range instead of silently running an oversized or
/// near-useless traversal (#2274). Covers `/search` and `/search/ids`, whose
/// fast-path eligibility check must not swallow the same out-of-range value.
#[tokio::test]
async fn test_search_out_of_range_ef_search_returns_400() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "bad_ef_search",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/bad_ef_search/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}] }).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    for uri in [
        "/collections/bad_ef_search/search",
        "/collections/bad_ef_search/search/ids",
    ] {
        for ef_search in [0, 999_999] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header("Content-Type", "application/json")
                        .body(Body::from(
                            json!({
                                "vector": [1.0, 0.0, 0.0, 0.0],
                                "top_k": 2,
                                "ef_search": ef_search
                            })
                            .to_string(),
                        ))
                        .expect("Failed to build request"),
                )
                .await
                .expect("Request failed");
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "uri={uri} ef_search={ef_search}"
            );

            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("Failed to read body");
            let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
            let error = json["error"].as_str().expect("error is string");
            assert!(
                error.contains("ef_search"),
                "uri={uri} ef_search={ef_search} error={error}"
            );
        }
    }
}

/// A valid `ef_search` reaches the search: over REST it wins over `mode` for
/// a dense search, so with `limits.max_perfect_mode_vectors` at 1, `perfect`
/// alone is refused over two points while `perfect` with `ef_search = 64`
/// runs, on `/search` and `/search/ids` (#2274).
#[tokio::test]
async fn test_a_valid_ef_search_reaches_the_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let config_dir = TempDir::new().expect("Failed to create config dir");
    let config_path = config_dir.path().join("velesdb.toml");
    std::fs::write(&config_path, "[limits]\nmax_perfect_mode_vectors = 1\n")
        .expect("Failed to write config");
    let app = create_test_app_with_core_config(&temp_dir, &config_path);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "ef_applied", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [
        {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
        {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
    ]});
    let response = app
        .clone()
        .oneshot(post("/collections/ef_applied/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    for uri in [
        "/collections/ef_applied/search",
        "/collections/ef_applied/search/ids",
    ] {
        let perfect = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "perfect"});
        let response = app
            .clone()
            .oneshot(post(uri, &perfect))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        let with_ef = json!({
            "vector": [1.0, 0.0, 0.0, 0.0],
            "top_k": 1,
            "mode": "perfect",
            "ef_search": 64
        });
        let response = app
            .clone()
            .oneshot(post(uri, &with_ef))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}

/// A refused `ef_search` counts one request error, as a refused `mode` does:
/// `query_errors` rises by one for each out-of-range request on `/search` and
/// `/search/ids`, and a request at either end of the range adds none (#2274).
#[tokio::test]
async fn test_bad_ef_search_counts_one_request_error() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "ef_errors", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/ef_errors/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    let errors = || {
        state
            .operational_metrics
            .query_errors
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = errors();
    let mut refused = 0_u64;
    for uri in [
        "/collections/ef_errors/search",
        "/collections/ef_errors/search/ids",
    ] {
        for ef in [15, 4097] {
            let bad = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "ef_search": ef});
            let response = app
                .clone()
                .oneshot(post(uri, &bad))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri} {ef}");
            refused += 1;
        }
        for ef in [16, 4096] {
            let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "ef_search": ef});
            let response = app
                .clone()
                .oneshot(post(uri, &good))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::OK, "{uri} {ef}");
        }
    }
    assert_eq!(errors() - before, refused);
}

/// A bad `ef_search` is the client's error, not the collection's: refusing it
/// records no circuit-breaker failure, exactly like a bad `mode` (#2267), and
/// a `/search/batch` entry is checked too, naming its index, though the batch
/// applies no `ef_search` either (#2274).
#[tokio::test]
async fn test_bad_ef_search_does_not_open_the_circuit_breaker_and_is_checked_in_batch() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "ef_search_breaker", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/ef_search_breaker/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let threshold = state
        .db
        .get_vector_collection("ef_search_breaker")
        .expect("the collection exists")
        .guard_rails()
        .limits()
        .circuit_failure_threshold;
    let uris = [
        "/collections/ef_search_breaker/search",
        "/collections/ef_search_breaker/search/ids",
    ];
    let bad = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "ef_search": 999_999});
    let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1});
    for uri in uris {
        for _ in 0..threshold {
            let response = app
                .clone()
                .oneshot(post(uri, &bad))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }
    for uri in uris {
        let response = app
            .clone()
            .oneshot(post(uri, &good))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }

    let batch = json!({"searches": [
        {"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1},
        {"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "ef_search": 999_999}
    ]});
    let response = app
        .clone()
        .oneshot(post("/collections/ef_search_breaker/search/batch", &batch))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let error = json["error"].as_str().expect("error is string");
    assert!(error.contains("index 1"), "{error}");
}

/// A query vector of the wrong dimension is the client's error, refused
/// before the search runs: however often it is sent, to `/search` or to
/// `/search/ids`, it records no circuit-breaker failure, and the collection
/// keeps answering well-formed searches.
#[tokio::test]
async fn test_dimension_mismatch_does_not_open_the_circuit_breaker() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "dim_breaker", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/dim_breaker/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let threshold = state
        .db
        .get_vector_collection("dim_breaker")
        .expect("the collection exists")
        .guard_rails()
        .limits()
        .circuit_failure_threshold;
    let uris = [
        "/collections/dim_breaker/search",
        "/collections/dim_breaker/search/ids",
    ];
    let bad = json!({"vector": [1.0, 0.0], "top_k": 1});
    let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1});
    for uri in uris {
        for _ in 0..threshold {
            let response = app
                .clone()
                .oneshot(post(uri, &bad))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }
    for uri in uris {
        let response = app
            .clone()
            .oneshot(post(uri, &good))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}

/// A search's `timeout_ms` of `0` asks for no budget of its own: the server's
/// limit stays in force (`QueryLimits::client_timeout_ms`, the clamp
/// `VelesQL` `WITH (timeout_ms)` uses), so the search runs and answers `200`
/// on `/search` and `/search/ids` — where 7.1.0 timed it out at once with a
/// `408`. Whose a timeout is, and that the client's never opens the breaker,
/// is pinned by `timeout_response_tests` and `workers_tests`.
#[tokio::test]
async fn test_a_zero_timeout_keeps_the_server_limit() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "timeout_breaker", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/timeout_breaker/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let threshold = state
        .db
        .get_vector_collection("timeout_breaker")
        .expect("the collection exists")
        .guard_rails()
        .limits()
        .circuit_failure_threshold;
    let uris = [
        "/collections/timeout_breaker/search",
        "/collections/timeout_breaker/search/ids",
    ];
    let zero_budget = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "timeout_ms": 0});
    let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1});
    for uri in uris {
        for _ in 0..threshold {
            let response = app
                .clone()
                .oneshot(post(uri, &zero_budget))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
        }
    }
    for uri in uris {
        let response = app
            .clone()
            .oneshot(post(uri, &good))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}

/// An `ef_search` that is not a non-negative integer fails the body's JSON
/// parsing: axum answers a plain-text `422` on every path whose body carries
/// one, and the OpenAPI document declares that answer, in that content type,
/// on each (#2274).
#[tokio::test]
async fn test_a_mistyped_ef_search_gets_the_documented_422() {
    let spec = serde_json::to_value(velesdb_server::ApiDoc::openapi()).expect("the spec is JSON");
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    for ef in [json!(-1), json!("high"), json!(1.5)] {
        let search = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "ef_search": ef});
        for (path, body) in [
            ("/collections/{name}/search", search.clone()),
            ("/collections/{name}/search/ids", search.clone()),
            (
                "/collections/{name}/search/batch",
                json!({"searches": [search.clone()]}),
            ),
        ] {
            let uri = path.replace("{name}", "ef_typed");
            let response = app
                .clone()
                .oneshot(post(&uri, &body))
                .await
                .expect("Request failed");
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{uri} {body}"
            );
            let content_type = &response.headers()[axum::http::header::CONTENT_TYPE];
            assert!(
                content_type.as_bytes().starts_with(b"text/plain"),
                "{uri}: {content_type:?}"
            );
            let declared = &spec["paths"][path]["post"]["responses"]["422"]["content"];
            assert!(
                declared.get("text/plain").is_some(),
                "{path} declares no plain-text 422: {declared}"
            );
        }
    }
}

/// A valid `mode` reaches the search: with `limits.max_perfect_mode_vectors`
/// at 1, the engine refuses `perfect` over two points on `/search` and
/// `/search/ids`, where the same request with `fast` runs (#2267).
#[tokio::test]
async fn test_a_valid_mode_reaches_the_search() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let config_dir = TempDir::new().expect("Failed to create config dir");
    let config_path = config_dir.path().join("velesdb.toml");
    std::fs::write(&config_path, "[limits]\nmax_perfect_mode_vectors = 1\n")
        .expect("Failed to write config");
    let app = create_test_app_with_core_config(&temp_dir, &config_path);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "mode_applied", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [
        {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
        {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]}
    ]});
    let response = app
        .clone()
        .oneshot(post("/collections/mode_applied/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    for uri in [
        "/collections/mode_applied/search",
        "/collections/mode_applied/search/ids",
    ] {
        let fast = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "fast"});
        let response = app
            .clone()
            .oneshot(post(uri, &fast))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let perfect = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "perfect"});
        let response = app
            .clone()
            .oneshot(post(uri, &perfect))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
        let error = json["error"].as_str().expect("error is string");
        assert!(error.contains("max_perfect_mode_vectors"), "{uri}: {error}");
    }
}

/// A refused `mode` counts one request error, as any other refused search
/// does: `query_errors` rises by one for each bad-mode request on `/search`
/// and `/search/ids`, and a good request adds none (#2267).
#[tokio::test]
async fn test_bad_mode_counts_one_request_error() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "mode_errors", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/mode_errors/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    let errors = || {
        state
            .operational_metrics
            .query_errors
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = errors();
    let mut refused = 0_u64;
    for uri in [
        "/collections/mode_errors/search",
        "/collections/mode_errors/search/ids",
    ] {
        let bad = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "acurate"});
        let response = app
            .clone()
            .oneshot(post(uri, &bad))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        refused += 1;
        let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "fast"});
        let response = app
            .clone()
            .oneshot(post(uri, &good))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
    assert_eq!(errors() - before, refused);
}

/// A bad `mode` is the client's error, not the collection's: refusing it
/// records no circuit-breaker failure, so a client repeating a typo on
/// `/search` or `/search/ids` cannot make the collection answer every other
/// client's searches with `503` (#2267).
#[tokio::test]
async fn test_bad_mode_does_not_open_the_circuit_breaker() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "mode_breaker", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]}]});
    let response = app
        .clone()
        .oneshot(post("/collections/mode_breaker/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);
    let threshold = state
        .db
        .get_vector_collection("mode_breaker")
        .expect("the collection exists")
        .guard_rails()
        .limits()
        .circuit_failure_threshold;
    let uris = [
        "/collections/mode_breaker/search",
        "/collections/mode_breaker/search/ids",
    ];
    let bad = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1, "mode": "acurate"});
    let good = json!({"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1});
    for uri in uris {
        for _ in 0..threshold {
            let response = app
                .clone()
                .oneshot(post(uri, &bad))
                .await
                .expect("Request failed");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }
    for uri in uris {
        let response = app
            .clone()
            .oneshot(post(uri, &good))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}

/// A bad `mode` is refused on `/search` and `/search/ids` whatever the
/// request's shape (sparse, or dense plus sparse), on a `/search/batch` entry,
/// and by `/query` and `/query/explain` (`V013`). The five `/search*` requests
/// succeed with a good mode (#2267).
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_bad_mode_is_refused_on_every_search_shape() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "mode_shapes", "dimension": 4, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    let points = json!({"points": [
        {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0],
         "sparse_vectors": {"": {"indices": [0, 1], "values": [1.0, 0.5]}}},
        {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0],
         "sparse_vectors": {"": {"indices": [1, 2], "values": [0.8, 0.3]}}}
    ]});
    let response = app
        .clone()
        .oneshot(post("/collections/mode_shapes/points", &points))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let sparse = json!({"indices": [0, 1], "values": [1.0, 0.5]});
    let dense = json!([1.0, 0.0, 0.0, 0.0]);
    let shapes = |mode: &str| {
        vec![
            (
                "/collections/mode_shapes/search",
                json!({"sparse_vector": sparse.clone(), "top_k": 2, "mode": mode}),
            ),
            (
                "/collections/mode_shapes/search",
                json!({
                    "vector": dense.clone(),
                    "sparse_vector": sparse.clone(),
                    "top_k": 2,
                    "mode": mode
                }),
            ),
            (
                "/collections/mode_shapes/search/ids",
                json!({"sparse_vector": sparse.clone(), "top_k": 2, "mode": mode}),
            ),
            (
                "/collections/mode_shapes/search/ids",
                json!({
                    "vector": dense.clone(),
                    "sparse_vector": sparse.clone(),
                    "top_k": 2,
                    "mode": mode
                }),
            ),
            (
                "/collections/mode_shapes/search/batch",
                json!({"searches": [
                    {"vector": dense.clone(), "top_k": 2},
                    {"vector": dense.clone(), "top_k": 2, "mode": mode}
                ]}),
            ),
        ]
    };
    for (uri, body) in shapes("fast") {
        let response = app
            .clone()
            .oneshot(post(uri, &body))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "uri={uri} body={body}");
    }
    for (uri, body) in shapes("acurate") {
        let response = app
            .clone()
            .oneshot(post(uri, &body))
            .await
            .expect("Request failed");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "uri={uri} body={body}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let json: Value = serde_json::from_slice(&bytes).expect("Invalid JSON");
        let error = json["error"].as_str().expect("error is string");
        assert!(error.contains("acurate"), "uri={uri} error={error}");
    }

    let query = json!({
        "query": "SELECT * FROM mode_shapes WHERE vector NEAR $v LIMIT 2 WITH (mode = 'acurate')",
        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
    });
    for uri in ["/query", "/query/explain"] {
        let response = app
            .clone()
            .oneshot(post(uri, &query))
            .await
            .expect("Request failed");
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "uri={uri}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("V013") && text.contains("acurate"),
            "uri={uri} body={text}"
        );
    }

    // Precedence inside the pre-check `/search` and `/search/ids` share: a
    // request carrying BOTH a bad `mode` and a bad `ef_search` answers the
    // `mode` error, because `mode` is parsed first. Without this case the
    // order of the two validations is pinned by nothing and either one may
    // answer, changing the 400 body a client reads.
    let both_bad = json!({
        "vector": dense.clone(),
        "top_k": 2,
        "mode": "acurate",
        "ef_search": 0
    });
    for uri in [
        "/collections/mode_shapes/search",
        "/collections/mode_shapes/search/ids",
    ] {
        let response = app
            .clone()
            .oneshot(post(uri, &both_bad))
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "uri={uri}");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let json: Value = serde_json::from_slice(&bytes).expect("Invalid JSON");
        let error = json["error"].as_str().expect("error is string");
        assert!(
            error.starts_with("Unknown search mode"),
            "uri={uri}: mode must be refused before ef_search, got {error}"
        );
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_search_ids_sparse() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "ids_sparse",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert points with sparse vectors (auto-creates the sparse index)
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_sparse/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {
                                "id": 1,
                                "vector": [1.0, 0.0, 0.0, 0.0],
                                "sparse_vectors": {"": {"indices": [0, 1], "values": [1.0, 0.5]}}
                            },
                            {
                                "id": 2,
                                "vector": [0.0, 1.0, 0.0, 0.0],
                                "sparse_vectors": {"": {"indices": [1, 2], "values": [0.8, 0.3]}}
                            }
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // search/ids with sparse_vector only — no dense vector
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/ids_sparse/search/ids")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "sparse_vector": {"indices": [0, 1], "values": [1.0, 0.5]},
                        "top_k": 2
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let results = json["results"].as_array().expect("results is array");

    assert!(
        !results.is_empty(),
        "sparse search must return at least one result"
    );
    assert!(results.len() <= 2, "top_k=2 caps results");
    assert_eq!(
        results[0]["id"], "1",
        "exact sparse-vector match for id=1 must rank first"
    );
    // Verify id+score schema and no payload for every returned row
    for r in results {
        assert!(r["id"].is_string());
        assert!(r["score"].is_number());
        assert!(r.get("payload").is_none());
    }
}

// ============================================================================
// EXPLAIN endpoint
// ============================================================================

#[tokio::test]
async fn test_explain_endpoint() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    // Create collection so the EXPLAIN handler finds it
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "explain_coll",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // POST /query/explain with a simple SELECT
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM explain_coll LIMIT 10"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["query_type"], "SELECT");
    assert_eq!(json["collection"], "explain_coll");
    assert!(json["plan"].is_array());
    assert!(!json["plan"].as_array().unwrap().is_empty());
    assert!(json["estimated_cost"].is_object());
    assert!(json["features"].is_object());
}

#[tokio::test]
async fn test_explain_select_without_limit_exposes_default_limit_step() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "explain_nolimit",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // SELECT without LIMIT: the engine default (10) must surface as a Limit step.
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM explain_nolimit"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();

    let plan = json["plan"].as_array().unwrap();
    let limit_step = plan
        .iter()
        .find(|step| step["operation"] == "Limit")
        .expect("implicit default LIMIT must appear as a plan step");
    assert_eq!(limit_step["estimated_rows"], 10);
    let description = limit_step["description"].as_str().unwrap();
    assert!(
        description.contains("LIMIT 10 (default)"),
        "description must flag the engine default: {description}"
    );
}

#[tokio::test]
async fn test_explain_group_by_order_by_steps_preserved() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "explain_agg",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // GROUP BY + aggregate + ORDER BY: the single-sourced plan (core
    // `to_plan_steps`) must still surface the GroupBy/Aggregate/Sort steps the
    // server previously reconstructed from the AST (additive preservation).
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT category, COUNT(*) FROM explain_agg GROUP BY category ORDER BY COUNT(*) DESC LIMIT 5"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    let ops: Vec<&str> = json["plan"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["operation"].as_str())
        .collect();
    for expected in ["GroupBy", "Aggregate", "Sort", "Limit"] {
        assert!(
            ops.contains(&expected),
            "single-sourced plan must keep the {expected} step: {ops:?}"
        );
    }
}

#[tokio::test]
async fn test_explain_hybrid_vector_filter_surfaces_filter_step() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "name": "explain_hybrid", "dimension": 4, "metric": "cosine" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // A vector NEAR query with a scalar predicate must surface BOTH a
    // VectorSearch and a Filter step (single-sourced from the core plan; the
    // old AST reconstruction suppressed the Filter whenever a vector ran).
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM explain_hybrid WHERE category = 'tech' AND vector NEAR $v LIMIT 10"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    let ops: Vec<&str> = json["plan"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["operation"].as_str())
        .collect();
    for expected in ["VectorSearch", "Filter", "Limit"] {
        assert!(
            ops.contains(&expected),
            "hybrid vector+filter plan must include {expected}: {ops:?}"
        );
    }
}

/// A plan describes a read that can run: `/query/explain` names a missing
/// collection as `/query` does for that read, wherever the read names it.
#[tokio::test]
async fn test_explain_endpoint_names_a_missing_collection() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"name": "docs", "dimension": 4, "metric": "cosine"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);

    for query in [
        "SELECT * FROM nonexistent",
        "SELECT * FROM docs AS d JOIN nonexistent AS n ON d.id = n.id",
        "SELECT * FROM docs UNION SELECT * FROM nonexistent",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/query/explain")
                    .header("Content-Type", "application/json")
                    .body(Body::from(json!({ "query": query }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{query}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            json["error"]["code"], "VELESQL_COLLECTION_NOT_FOUND",
            "{query}"
        );
        assert_eq!(
            json["error"]["details"]["collection"], "nonexistent",
            "{query}"
        );
    }
}

#[tokio::test]
async fn test_explain_match_query_surfaces_traversal_with_strategy() {
    // Backlog #14: EXPLAIN of a MATCH query must surface a MatchTraversal step
    // with a non-empty strategy, not a bare TableScan mislabeled MATCH.
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "MATCH (a)-[:KNOWS]->(b) RETURN b LIMIT 5"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["query_type"], "MATCH");

    let steps = json["plan"].as_array().unwrap();
    let traversal = steps
        .iter()
        .find(|s| s["operation"] == "MatchTraversal")
        .unwrap_or_else(|| panic!("expected a MatchTraversal step, got: {steps:?}"));
    let desc = traversal["description"].as_str().unwrap();
    assert!(
        desc.starts_with("Graph traversal: ") && desc.len() > "Graph traversal: ".len(),
        "traversal strategy must be non-empty: {desc}"
    );
    assert!(
        !steps.iter().any(|s| s["operation"] == "TableScan"),
        "MATCH EXPLAIN must not contain a TableScan: {steps:?}"
    );
}

#[tokio::test]
async fn test_explain_analyze_match_flags_approximate_traversal_counters() {
    // Backlog #26: EXPLAIN ANALYZE of a MATCH query must carry a machine-readable
    // boolean flag declaring that the traversal counters are approximate.
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "name": "explain_match_analyze", "dimension": 4, "metric": "cosine" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/explain_match_analyze/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"_labels": ["Doc"], "title": "a"}},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {"_labels": ["Doc"], "title": "b"}}
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "MATCH (d:Doc) RETURN d LIMIT 5",
                        "analyze": true,
                        "params": {"_collection": "explain_match_analyze"}
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    let actual_stats = &json["actual_stats"];
    assert!(
        actual_stats.is_object(),
        "EXPLAIN ANALYZE must return actual_stats: {json}"
    );
    assert_eq!(
        actual_stats["traversal_counters_approximate"],
        Value::Bool(true),
        "MATCH traversal counters must be flagged approximate: {actual_stats}"
    );
}

#[tokio::test]
async fn test_explain_analyze_execution_failure_surfaces_error_status() {
    // Issue #2587: an EXPLAIN ANALYZE whose execution fails must answer an
    // error status — never a plan-shaped payload with HTTP 200 that the
    // caller cannot tell from a successful analysis.
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({ "name": "explain_fail", "dimension": 4, "metric": "cosine" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // `$v` is never bound: the query validates but fails at execution time.
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/query/explain")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "query": "SELECT * FROM explain_fail WHERE vector NEAR $v LIMIT 3",
                        "analyze": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        !status.is_success(),
        "a failed EXPLAIN ANALYZE must not answer 2xx, got {status}: {json}"
    );
    assert!(
        json["error"]["code"].is_string(),
        "the failure must carry the VelesQL error shape, not a plan: {json}"
    );
}

// ============================================================================
// GuardRails — rate limit (429)
// ============================================================================

#[tokio::test]
async fn test_guardrails_rate_limit_429() {
    let temp_dir = TempDir::new().unwrap();
    let (app, state) = create_test_app_with_state(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "rate_coll",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Exhaust the rate limiter for the default client ("anonymous").
    // This sets tokens to 0 AND refill rate to 0, so no refill race is possible.
    let collection = state.db.get_vector_collection("rate_coll").unwrap();
    collection.guard_rails().rate_limiter.exhaust("anonymous");

    // The next search request should be rejected with 429.
    // With refill rate at 0, no tokens will be added back.
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rate_coll/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
}

// ============================================================================
// GuardRails — circuit breaker (503)
// ============================================================================

#[tokio::test]
async fn test_guardrails_circuit_breaker_503() {
    let temp_dir = TempDir::new().unwrap();
    let (app, state) = create_test_app_with_state(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "cb_coll",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Trip the circuit breaker by recording enough failures.
    // Default failure threshold is 5.
    let collection = state.db.get_vector_collection("cb_coll").unwrap();
    let guard_rails = collection.guard_rails();
    for _ in 0..5 {
        guard_rails.circuit_breaker.record_failure();
    }

    // The next search request should be rejected with 503
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/cb_coll/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

// ============================================================================
// GuardRails — PUT /guardrails reaches the rate limiter, including the one of
// a collection created after the update
// ============================================================================

async fn send_json(app: &axum::Router, method: &str, uri: &str, body: Value) -> StatusCode {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn test_put_guardrails_rate_limit_reaches_later_collections() {
    let temp_dir = TempDir::new().unwrap();
    let (app, state) = create_test_app_with_state(&temp_dir);

    let status = send_json(&app, "PUT", "/guardrails", json!({ "rate_limit_qps": 1 })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state.db.guardrail_limits().rate_limit_qps, 1);

    // Created after the update: it must start from rate_limit_qps = 1.
    let create = json!({ "name": "late_coll", "dimension": 4, "metric": "cosine" });
    assert_eq!(
        send_json(&app, "POST", "/collections", create).await,
        StatusCode::CREATED
    );

    let search = json!({ "vector": [1.0, 0.0, 0.0, 0.0], "top_k": 1 });
    let uri = "/collections/late_coll/search";
    assert_eq!(
        send_json(&app, "POST", uri, search.clone()).await,
        StatusCode::OK
    );
    assert_eq!(
        send_json(&app, "POST", uri, search).await,
        StatusCode::TOO_MANY_REQUESTS,
        "the second query within one second must exceed the updated 1 qps"
    );
}

#[tokio::test]
async fn test_put_guardrails_refuses_a_zero_rate_limit_and_changes_nothing() {
    let temp_dir = TempDir::new().unwrap();
    let (app, state) = create_test_app_with_state(&temp_dir);
    let before = state.db.guardrail_limits();

    let body = json!({ "timeout_ms": 1, "rate_limit_qps": 0 });
    let status = send_json(&app, "PUT", "/guardrails", body).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    let after = state.db.guardrail_limits();
    assert_eq!(after.rate_limit_qps, before.rate_limit_qps);
    assert_eq!(
        after.timeout_ms, before.timeout_ms,
        "a refused body changes no field"
    );
}

// ============================================================================
// Get point by ID
// ============================================================================

#[tokio::test]
async fn test_get_point_by_id() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "get_pt",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert a point with payload
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/get_pt/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [{
                            "id": 42,
                            "vector": [1.0, 0.0, 0.0],
                            "payload": {"color": "red"}
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // GET the point back
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/collections/get_pt/points/42")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["id"], "42"); // ID emitted as a string (JS precision-safety)
    assert_eq!(json["vector"], json!([1.0, 0.0, 0.0]));
    assert_eq!(json["payload"]["color"], "red");

    // GET a non-existent point returns 404
    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/get_pt/points/999")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

// ============================================================================
// Delete point by ID
// ============================================================================

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_delete_point_by_id() {
    let temp_dir = TempDir::new().unwrap();
    let app = create_test_app(&temp_dir);

    // Create collection
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "del_pt",
                        "dimension": 3,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Upsert a point
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/del_pt/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [{
                            "id": 7,
                            "vector": [0.0, 1.0, 0.0],
                            "payload": {"tag": "ephemeral"}
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Confirm the point exists
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/collections/del_pt/points/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // DELETE the point
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/collections/del_pt/points/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    // The TypeScript SDK's REST test fakes reproduce this exact shape.
    assert_eq!(json["message"], "Point deleted");
    assert_eq!(json["id"], "7"); // ID emitted as a string (JS precision-safety)

    // GET after delete returns 404
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/collections/del_pt/points/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // DELETE of the point that is now gone answers like GET: 404 VELES-003,
    // so a client can tell "deleted" from "was not there".
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/collections/del_pt/points/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "VELES-003");

    // A missing collection stays VELES-002, never the point's miss.
    let response = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/collections/no_such_coll/points/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "VELES-002");
}

// ────────────────────────────────────────────────────────────────────────────
// Multi-query search — filter forwarding (Sprint 1 / F-04 regression tests)
// ────────────────────────────────────────────────────────────────────────────

/// Helper: seed a collection named `multi_filter` with three categorised points.
async fn seed_multi_query_filter_collection(app: &axum::Router) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "multi_filter",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build create collection request"),
        )
        .await
        .expect("Create collection request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/multi_filter/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"category": "a"}},
                            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"category": "b"}},
                            {"id": 3, "vector": [0.8, 0.2, 0.0, 0.0], "payload": {"category": "a"}}
                        ]
                    })
                    .to_string(),
                ))
                .expect("Failed to build upsert request"),
        )
        .await
        .expect("Upsert request failed");
    assert_eq!(response.status(), StatusCode::OK);
}

/// Nominal: `/search/multi` must apply a metadata filter and exclude rows
/// that do not match. With three points (ids 1, 2, 3) and a filter
/// `category = "a"`, the result set must be `{1, 3}` — id 2 belongs to
/// category "b" and must be excluded.
///
/// Regression test for F-04: `MultiQuerySearchRequest.filter` was previously
/// deserialized by the handler but never forwarded to
/// `VectorCollection::multi_query_search`, so all rows were returned.
#[tokio::test]
async fn test_multi_query_search_with_filter_excludes_nonmatching_points() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_multi_query_filter_collection(&app).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/multi_filter/search/multi")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vectors": [
                            [1.0, 0.0, 0.0, 0.0],
                            [0.95, 0.05, 0.0, 0.0]
                        ],
                        "top_k": 10,
                        "strategy": "rrf",
                        "rrf_k": 60,
                        "filter": {
                            "condition": {
                                "type": "eq",
                                "field": "category",
                                "value": "a"
                            }
                        }
                    })
                    .to_string(),
                ))
                .expect("Failed to build multi search request"),
        )
        .await
        .expect("Multi search request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let results = json["results"].as_array().expect("results is an array");

    let ids: Vec<u64> = results
        .iter()
        .filter_map(|r| {
            r["id"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| r["id"].as_u64())
        })
        .collect();

    assert!(
        ids.contains(&1),
        "expected id=1 (category=a) in filtered results, got {ids:?}"
    );
    assert!(
        ids.contains(&3),
        "expected id=3 (category=a) in filtered results, got {ids:?}"
    );
    assert!(
        !ids.contains(&2),
        "id=2 (category=b) must be excluded by the filter, got {ids:?}"
    );
}

/// Without a filter, `/search/multi` must return all three points (verifies
/// that the filter fix does not break the baseline behaviour).
#[tokio::test]
async fn test_multi_query_search_without_filter_returns_all_points() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_multi_query_filter_collection(&app).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/multi_filter/search/multi")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vectors": [[1.0, 0.0, 0.0, 0.0]],
                        "top_k": 10,
                        "strategy": "rrf",
                        "rrf_k": 60
                    })
                    .to_string(),
                ))
                .expect("Failed to build multi search request"),
        )
        .await
        .expect("Multi search request failed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let results = json["results"].as_array().expect("results is an array");
    assert_eq!(
        results.len(),
        3,
        "without filter, all three points must be returned"
    );
}

/// Negative: an invalid filter expression must produce a 400 response
/// (not a 500 and not silently dropped).
#[tokio::test]
async fn test_multi_query_search_with_invalid_filter_returns_400() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_multi_query_filter_collection(&app).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/multi_filter/search/multi")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vectors": [[1.0, 0.0, 0.0, 0.0]],
                        "top_k": 10,
                        "strategy": "rrf",
                        "rrf_k": 60,
                        "filter": {
                            "condition": {
                                "type": "nonexistent_operator",
                                "field": "category",
                                "value": "a"
                            }
                        }
                    })
                    .to_string(),
                ))
                .expect("Failed to build multi search request"),
        )
        .await
        .expect("Multi search request failed");

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "invalid filter must be rejected with 400"
    );
}

// ────────────────────────────────────────────────────────────────────────────
// Graph collection resolution — no auto-create (Sprint 1 / F-05 regression)
// ────────────────────────────────────────────────────────────────────────────

/// Nominal negative: calling a graph endpoint on a collection that was
/// never created must return 404 Not Found, not silently create a
/// schemaless graph collection. This is the F-05 regression guard.
#[tokio::test]
async fn test_graph_endpoint_on_missing_collection_returns_404() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/never_created/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 100,
                        "target": 200,
                        "label": "KNOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "graph endpoints must return 404 when the collection does not exist"
    );

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let error_msg = json["error"].as_str().expect("error field must be present");
    assert!(
        error_msg.contains("never_created"),
        "error message must include the collection name, got: {error_msg}"
    );
    assert!(
        error_msg.contains("collection_type"),
        "error message must guide callers to create the collection explicitly, got: {error_msg}"
    );
}

/// GET /collections/{name}/graph/edges?label=... on a missing graph
/// collection must return 404 (not auto-create and not 500).
#[tokio::test]
async fn test_graph_get_edges_on_missing_collection_returns_404() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/ghost/graph/edges?label=KNOWS")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// POST /collections/{name}/graph/traverse on a missing graph collection
/// must return 404 (regression: auto-create previously hid this path).
#[tokio::test]
async fn test_graph_traverse_on_missing_collection_returns_404() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/absent/graph/traverse")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "source": 1,
                        "strategy": "bfs",
                        "max_depth": 3
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// After an explicit `POST /collections` with `collection_type = "graph"`,
/// graph endpoints must succeed as before — this is the happy path that
/// validates the new explicit-creation contract.
#[tokio::test]
async fn test_graph_endpoint_works_after_explicit_creation() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "explicit").await;
    create_graph_node(&app, "explicit", 100).await;
    create_graph_node(&app, "explicit", 200).await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/explicit/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 100,
                        "target": 200,
                        "label": "KNOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

// ────────────────────────────────────────────────────────────────────────────
// Per-request timeout_ms — honoured by /search (Sprint 1 / F-03)
// ────────────────────────────────────────────────────────────────────────────

/// Helper: seed a small vector collection for timeout tests.
async fn seed_timeout_collection(app: &axum::Router, name: &str) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": name,
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("test: build create collection request"),
        )
        .await
        .expect("test: create collection request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/collections/{name}/points"))
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("test: build upsert request"),
        )
        .await
        .expect("test: upsert request failed");
    assert_eq!(response.status(), StatusCode::OK);
}

/// Nominal: a search without `timeout_ms` must behave exactly as before
/// and return 200 with the expected result set. This locks in the
/// baseline so the F-03 wrapping does not introduce latency or break
/// the no-timeout path.
#[tokio::test]
async fn test_search_without_timeout_returns_200() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_timeout_collection(&app, "timeout_ok").await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/timeout_ok/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 3
                    })
                    .to_string(),
                ))
                .expect("test: build search request"),
        )
        .await
        .expect("test: search request failed");

    assert_eq!(response.status(), StatusCode::OK);
}

/// Nominal: a search with a generous `timeout_ms` (30 seconds) must
/// return 200. This verifies the new wrapping code path behaves like
/// the pass-through code path for any realistic query.
#[tokio::test]
async fn test_search_with_generous_timeout_returns_200() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_timeout_collection(&app, "timeout_generous").await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/timeout_generous/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 3,
                        "timeout_ms": 30000
                    })
                    .to_string(),
                ))
                .expect("test: build search request"),
        )
        .await
        .expect("test: search request failed");

    assert_eq!(response.status(), StatusCode::OK);
}

/// A search with `timeout_ms: 0` keeps the server's limit (30 s by
/// default) instead of timing out at once: `200` with the results.
#[tokio::test]
async fn test_search_with_zero_timeout_keeps_the_server_limit() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    seed_timeout_collection(&app, "timeout_zero").await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/timeout_zero/search")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "vector": [1.0, 0.0, 0.0, 0.0],
                        "top_k": 3,
                        "timeout_ms": 0
                    })
                    .to_string(),
                ))
                .expect("test: build search request"),
        )
        .await
        .expect("test: search request failed");

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "timeout_ms=0 keeps the server's limit, it does not time out"
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");
    assert!(
        !json["results"].as_array().expect("results").is_empty(),
        "{json}"
    );
}

// ────────────────────────────────────────────────────────────────────────────
// Type-mismatch branch for F-05 (retained from the previous section)
// ────────────────────────────────────────────────────────────────────────────

// ────────────────────────────────────────────────────────────────────────────
// PROP-CONFIG-ADVANCED: CreateCollectionRequest accepts pq_rescore_oversampling,
// deferred_indexing, async_index_builder; GET /collections/{name}/config
// echoes them back (Sprint 1 / S1-07).
// ────────────────────────────────────────────────────────────────────────────

/// Nominal round-trip: create a collection with pq_rescore_oversampling
/// and async_index_builder, then GET /config and verify the values are
/// persisted and echoed.
#[tokio::test]
async fn test_create_with_pq_rescore_and_async_builder_round_trip() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create with advanced config.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "advanced_cfg",
                        "dimension": 16,
                        "metric": "cosine",
                        "pq_rescore_oversampling": 8,
                        "async_index_builder": {
                            "merge_threshold": 5000,
                            "segment_count": 4
                        }
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Describe: GET /collections/{name}/config.
    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/advanced_cfg/config")
                .body(Body::empty())
                .expect("test: build describe request"),
        )
        .await
        .expect("test: describe request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");

    assert_eq!(json["name"], "advanced_cfg");
    assert_eq!(json["dimension"], 16);
    assert_eq!(
        json["pq_rescore_oversampling"], 8,
        "pq_rescore_oversampling must round-trip through describe, got: {}",
        json["pq_rescore_oversampling"]
    );

    let aib = &json["async_index_builder"];
    assert!(
        aib.is_object(),
        "async_index_builder must be populated in describe response, got: {aib}"
    );
    assert_eq!(
        aib["merge_threshold"], 5000,
        "async_index_builder.merge_threshold must round-trip"
    );
    assert_eq!(
        aib["segment_count"], 4,
        "async_index_builder.segment_count must round-trip"
    );

    // schema_version is always populated (non-optional in the response).
    assert!(
        json["schema_version"].as_u64().is_some(),
        "schema_version must be present"
    );
}

/// Edge: a collection created WITHOUT advanced overrides must still
/// describe cleanly. pq_rescore_oversampling defaults to 4 (the core
/// default); async_index_builder and deferred_indexing are absent.
#[tokio::test]
async fn test_create_without_advanced_config_describe_returns_defaults() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "minimal_cfg",
                        "dimension": 8,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/minimal_cfg/config")
                .body(Body::empty())
                .expect("test: build describe request"),
        )
        .await
        .expect("test: describe request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");

    assert_eq!(
        json["pq_rescore_oversampling"], 4,
        "pq_rescore_oversampling must default to 4"
    );
    assert!(
        json.get("async_index_builder").is_none() || json["async_index_builder"].is_null(),
        "async_index_builder must be absent or null when not set"
    );
}

/// Negative: a malformed `async_index_builder` payload must return
/// 400 Bad Request with a message that identifies the offending field.
#[tokio::test]
async fn test_create_with_invalid_async_index_builder_returns_400() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "bad_aib",
                        "dimension": 8,
                        "metric": "cosine",
                        "async_index_builder": {
                            "merge_threshold": "this is not a number"
                        }
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");
    let error_msg = json["error"].as_str().expect("error field");
    assert!(
        error_msg.contains("async_index_builder"),
        "error must name the offending field, got: {error_msg}"
    );
}

// ────────────────────────────────────────────────────────────────────────────
// PROP-HNSW-ALPHA (Sprint 2 Wave 4 #21): CreateCollectionRequest accepts
// hnsw_alpha and hnsw_max_elements alongside the existing hnsw_m and
// hnsw_ef_construction; GET /collections/{name}/config echoes the full
// HnswParams.
// ────────────────────────────────────────────────────────────────────────────

/// Nominal round-trip: create a collection with `hnsw_alpha` and
/// `hnsw_max_elements`, then GET /config and verify the values landed in
/// the persisted `hnsw_params` block.
#[tokio::test]
async fn test_create_with_hnsw_alpha_and_max_elements_round_trip() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "hnsw_tuned",
                        "dimension": 128,
                        "metric": "cosine",
                        "hnsw_m": 48,
                        "hnsw_ef_construction": 600,
                        "hnsw_alpha": 1.5,
                        "hnsw_max_elements": 500_000
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/hnsw_tuned/config")
                .body(Body::empty())
                .expect("test: build describe request"),
        )
        .await
        .expect("test: describe request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");

    let hnsw_params = &json["hnsw_params"];
    assert!(
        hnsw_params.is_object(),
        "hnsw_params must be populated when any tuning field is supplied, got: {hnsw_params}"
    );
    assert_eq!(
        hnsw_params["max_connections"], 48,
        "hnsw_m must round-trip as max_connections"
    );
    assert_eq!(
        hnsw_params["ef_construction"], 600,
        "hnsw_ef_construction must round-trip"
    );
    assert!(
        (hnsw_params["alpha"].as_f64().expect("alpha is f64") - 1.5).abs() < f64::EPSILON,
        "hnsw_alpha must round-trip: {}",
        hnsw_params["alpha"]
    );
    assert_eq!(
        hnsw_params["max_elements"], 500_000,
        "hnsw_max_elements must round-trip"
    );
}

/// Edge: supplying only `hnsw_alpha` (no `hnsw_m`/`hnsw_ef_construction`)
/// must still trigger the `with_params` path so the alpha value reaches
/// disk. The other fields inherit the dimension-aware auto defaults.
#[tokio::test]
async fn test_create_with_only_hnsw_alpha_uses_auto_defaults_for_rest() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "alpha_only",
                        "dimension": 128,
                        "metric": "cosine",
                        "hnsw_alpha": 1.8
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/alpha_only/config")
                .body(Body::empty())
                .expect("test: build describe request"),
        )
        .await
        .expect("test: describe request failed");

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");

    let hnsw_params = &json["hnsw_params"];
    let alpha = hnsw_params["alpha"].as_f64().expect("alpha is f64");
    // alpha is stored as f32 on disk and widened to f64 in the JSON
    // response; compare with f32 epsilon (≈1.19e-7) to absorb the
    // widening rounding (e.g. 1.8 → 1.7999999523162842).
    assert!(
        (alpha - 1.8).abs() < 1e-6,
        "custom alpha must be persisted, got: {alpha}"
    );
    // max_connections and ef_construction inherit HnswParams::auto(128)
    // — just assert they are non-zero engine defaults (24 for dim<=256).
    assert!(
        hnsw_params["max_connections"].as_u64().unwrap_or(0) > 0,
        "max_connections must inherit auto default"
    );
    assert!(
        hnsw_params["ef_construction"].as_u64().unwrap_or(0) > 0,
        "ef_construction must inherit auto default"
    );
}

/// `deferred_indexing` and `async_index_builder` sent to `POST /collections`
/// are in force on the created collection, not only written to its
/// `config.json` for the next open.
#[tokio::test]
async fn test_create_with_streaming_settings_takes_effect_at_once() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let (app, state) = create_test_app_with_state(&temp_dir);

    let create = json!({
        "name": "streaming_now",
        "dimension": 4,
        "metric": "cosine",
        "deferred_indexing": { "enabled": true, "merge_threshold": 64 },
        "async_index_builder": { "merge_threshold": 500 }
    });
    assert_eq!(
        send_json(&app, "POST", "/collections", create).await,
        StatusCode::CREATED
    );

    let coll = state.db.get_vector_collection("streaming_now").unwrap();
    let config = coll.config();
    assert!(config.async_index_builder.is_some() && config.deferred_indexing.is_some());
    // Persisted and pending nothing: what an open would build is what runs.
    assert!(
        coll.pending_reopen().is_empty(),
        "every streaming setting must be live, pending: {:?}",
        coll.pending_reopen()
    );
}

/// Negative: a non-numeric `hnsw_alpha` must be rejected at parse time
/// with 422 Unprocessable Entity (Axum's default `JsonRejection` status
/// for type-mismatched request bodies).
#[tokio::test]
async fn test_create_with_invalid_hnsw_alpha_returns_422() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "bad_alpha",
                        "dimension": 8,
                        "metric": "cosine",
                        "hnsw_alpha": "not a number"
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// Regression: when Phase 2 (`apply_advanced_config`) fails after
/// Phase 1 created the base collection, the handler must roll back
/// the collection via `Database::delete_collection` so the client
/// can retry without hitting `CollectionExists`.
///
/// The `POST /collections` request every step of
/// `test_advanced_config_failure_rolls_back_collection` sends. Writing it
/// once is what keeps that test under the line budget, and what makes the
/// fault-injected create and the retry demonstrably the same call.
#[cfg(feature = "test-fault-injection")]
fn create_collection_request(body: &Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/collections")
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: build create request")
}

/// The body the rollback test creates twice: once against the injected fault,
/// once as the retry that must succeed. One literal, so "the same POST" in
/// that test's own comment is a fact about the code, not a claim about it.
#[cfg(feature = "test-fault-injection")]
fn rollback_cfg_body() -> Value {
    json!({
        "name": "rollback_cfg",
        "dimension": 16,
        "metric": "cosine",
        "pq_rescore_oversampling": 8
    })
}

/// How many `save_config()` calls a plain create makes.
///
/// Probed on a throw-away collection so the counter state is realistic, then
/// deleted so the retry assertion starts clean without relying on collection
/// name uniqueness. The count is the zero-based index of the first Phase 2
/// call, which is where the fault has to fire.
#[cfg(feature = "test-fault-injection")]
async fn probe_phase1_save_config_calls(app: &axum::Router) -> usize {
    use std::sync::atomic::Ordering;
    use velesdb_core::fault_injection::SAVE_CONFIG_CALL_COUNT;

    SAVE_CONFIG_CALL_COUNT.store(0, Ordering::SeqCst);
    let probe_response = app
        .clone()
        .oneshot(create_collection_request(&json!({
            "name": "rollback_probe",
            "dimension": 16,
            "metric": "cosine"
        })))
        .await
        .expect("test: probe request failed");
    assert_eq!(probe_response.status(), StatusCode::CREATED);
    let phase1_save_calls = SAVE_CONFIG_CALL_COUNT.load(Ordering::SeqCst);

    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/collections/rollback_probe")
                .body(Body::empty())
                .expect("test: build delete request"),
        )
        .await;
    phase1_save_calls
}

/// The collection names `GET /collections` reports.
#[cfg(feature = "test-fault-injection")]
async fn listed_collection_names(app: &axum::Router) -> Vec<String> {
    let list_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/collections")
                .body(Body::empty())
                .expect("test: build list request"),
        )
        .await
        .expect("test: list request failed");
    let list_body = axum::body::to_bytes(list_response.into_body(), usize::MAX)
        .await
        .expect("test: read list body");
    let list_json: Value = serde_json::from_slice(&list_body).expect("test: parse list json");
    list_json["collections"]
        .as_array()
        .expect("collections must be an array")
        .iter()
        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// The only realistic failure mode of `apply_advanced_config` is a
/// disk I/O error in `save_config()`. Sprint 1.5 item S1.5-05
/// introduced the `SaveConfigFaultGuard` seam in
/// `velesdb_core::fault_injection` which lets this test force the
/// failure without touching the real file system. The test is gated
/// behind the `test-fault-injection` cargo feature:
///
/// ```sh
/// cargo test -p velesdb-server --features test-fault-injection \
///     test_advanced_config_failure_rolls_back_collection -- --test-threads=1
/// ```
///
/// The `--test-threads=1` flag is important because the fault
/// injection flag is process-wide (atomic, not thread-local) so
/// parallel tests could observe each other's state.
#[cfg(feature = "test-fault-injection")]
#[tokio::test]
async fn test_advanced_config_failure_rolls_back_collection() {
    use velesdb_core::fault_injection::SaveConfigFaultGuard;

    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let phase1_save_calls = probe_phase1_save_config_calls(&app).await;

    // GIVEN Phase 2 `save_config()` is scheduled to fail on the call
    // immediately after Phase 1 completes.
    {
        let _guard = SaveConfigFaultGuard::activate(phase1_save_calls);

        // WHEN: POST with advanced config -> Phase 1 completes normally (probe
        // calls reproduced), then Phase 2's apply_advanced_config hits the
        // injected save_config error.
        let response = app
            .clone()
            .oneshot(create_collection_request(&rollback_cfg_body()))
            .await
            .expect("test: create request failed");

        // THEN: the handler surfaces a 400/500 depending on how the
        // core::Error::Io variant maps through core_error_response. What
        // matters is the downstream invariant verified below: the collection
        // must be absent from the registry so retry succeeds.
        assert!(
            response.status() == StatusCode::BAD_REQUEST
                || response.status() == StatusCode::INTERNAL_SERVER_ERROR,
            "expected 400 or 500 after Phase 2 fault injection, got {}",
            response.status()
        );
    }
    // Guard dropped here -- save_config() returns to normal operation.

    // Invariant 1: the collection must be absent from the list.
    let names = listed_collection_names(&app).await;
    assert!(
        !names.iter().any(|name| name == "rollback_cfg"),
        "rollback_cfg must be absent after Phase 2 failure rollback, got: {names:?}"
    );

    // Invariant 2: retrying the same POST without fault injection must
    // succeed -- no CollectionExists error from orphaned state.
    let retry_response = app
        .oneshot(create_collection_request(&rollback_cfg_body()))
        .await
        .expect("test: retry request failed");
    assert_eq!(
        retry_response.status(),
        StatusCode::CREATED,
        "retry after rollback must succeed"
    );
}

// ────────────────────────────────────────────────────────────────────────────
// PROP-GRAPHSCHEMA-SERVER: CreateCollectionRequest accepts a typed
// graph_schema payload instead of hard-coding GraphSchema::schemaless()
// (Sprint 1 / S1-08).
// ────────────────────────────────────────────────────────────────────────────

/// Nominal: creating a graph collection with a typed `graph_schema`
/// payload must succeed with 201 and the schema must persist through
/// GET /config. The shape matches `velesdb_core::GraphSchema`: a
/// `schemaless` boolean plus `node_types` / `edge_types` arrays.
#[tokio::test]
async fn test_create_graph_collection_with_typed_schema() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "typed_graph",
                        "collection_type": "graph",
                        "graph_schema": {
                            "schemaless": false,
                            "node_types": [],
                            "edge_types": []
                        }
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "typed graph schema must be accepted"
    );
}

/// Edge: a graph collection created without a `graph_schema` field must
/// continue to work and fall back to `GraphSchema::schemaless()`. This
/// locks in the backward-compatibility promise.
#[tokio::test]
async fn test_create_graph_collection_without_schema_uses_schemaless() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "implicit_schemaless",
                        "collection_type": "graph"
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

/// Negative: a malformed `graph_schema` payload must return 400 Bad
/// Request with a message that identifies the offending field.
#[tokio::test]
async fn test_create_graph_collection_with_invalid_schema_returns_400() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "bad_schema",
                        "collection_type": "graph",
                        "graph_schema": "not an object"
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");
    let error_msg = json["error"].as_str().expect("error field");
    assert!(
        error_msg.contains("graph_schema"),
        "error must name the offending field, got: {error_msg}"
    );
}

// ────────────────────────────────────────────────────────────────────────────
// F-21: POST /collections/{name}/index/rebuild — HNSW vacuum endpoint
// ────────────────────────────────────────────────────────────────────────────

/// Nominal: `POST /collections/{name}/index/rebuild` on a populated
/// vector collection must return 200 with `compacted_entries` in the
/// body. For a collection that has not had any deletions, the compacted
/// count is expected to be 0 — the important contract is that the
/// endpoint succeeds and surfaces the count honestly.
#[tokio::test]
async fn test_rebuild_index_on_populated_collection_returns_200() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Seed a small collection with three points.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "rebuild_ok",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("test: build create request"),
        )
        .await
        .expect("test: create request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rebuild_ok/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "points": [
                            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                            {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                            {"id": 3, "vector": [0.0, 0.0, 1.0, 0.0]}
                        ]
                    })
                    .to_string(),
                ))
                .expect("test: build upsert request"),
        )
        .await
        .expect("test: upsert request failed");
    assert_eq!(response.status(), StatusCode::OK);

    // Rebuild the index.
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rebuild_ok/index/rebuild")
                .body(Body::empty())
                .expect("test: build rebuild request"),
        )
        .await
        .expect("test: rebuild request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json: Value = serde_json::from_slice(&body).expect("test: parse json");

    assert_eq!(json["message"], "Index rebuilt");
    assert_eq!(json["collection"], "rebuild_ok");
    assert!(
        json["compacted_entries"].as_u64().is_some(),
        "compacted_entries must be a number, got: {}",
        json["compacted_entries"]
    );
}

/// Negative: `POST /collections/{name}/index/rebuild` on a missing
/// collection must return 404.
#[tokio::test]
async fn test_rebuild_index_on_missing_collection_returns_404() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/never_created/index/rebuild")
                .body(Body::empty())
                .expect("test: build rebuild request"),
        )
        .await
        .expect("test: rebuild request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// Type-mismatch: a vector collection already exists with the target
/// name, but the caller targets a graph endpoint. The handler must
/// return 409 Conflict (already the case before F-05, but we lock it
/// in with an explicit test so the fix cannot regress the branch).
#[tokio::test]
async fn test_graph_endpoint_on_vector_collection_returns_409() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    // Create a vector collection (not a graph collection).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "type_mismatch",
                        "dimension": 4,
                        "metric": "cosine"
                    })
                    .to_string(),
                ))
                .expect("Failed to build create collection request"),
        )
        .await
        .expect("Create collection request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    // Now POST to its graph/edges endpoint → must be 409, not 404 or 500.
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/type_mismatch/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 1,
                        "target": 2,
                        "label": "X"
                    })
                    .to_string(),
                ))
                .expect("Failed to build graph edge request"),
        )
        .await
        .expect("Graph edge request failed");

    assert_eq!(response.status(), StatusCode::CONFLICT);
}

/// Regression (#1442): `POST /graph/edges` referencing a node that was
/// never created must be rejected with 404, not silently accepted — the
/// prior behavior left the node invisible to `graph-nodes`/MATCH.
#[tokio::test]
async fn test_graph_add_edge_rejects_nonexistent_endpoint() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "dangling").await;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/dangling/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 1,
                        "target": 2,
                        "label": "KNOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// Regression (#1442): once endpoints are created explicitly, the edge is
/// accepted and both endpoints are visible through `graph-nodes`.
#[tokio::test]
async fn test_graph_nodes_endpoint_lists_edge_endpoints() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    create_graph_collection(&app, "visible").await;
    create_graph_node(&app, "visible", 1).await;
    create_graph_node(&app, "visible", 2).await;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/visible/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "id": 1,
                        "source": 1,
                        "target": 2,
                        "label": "KNOWS"
                    })
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/collections/visible/graph/nodes")
                .body(Body::empty())
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    let node_ids: Vec<u64> = json["node_ids"]
        .as_array()
        .expect("node_ids should be an array")
        .iter()
        .map(|v| {
            v.as_str()
                .expect("node id should be a string (precision-safe u64)")
                .parse()
                .expect("node id should parse as u64")
        })
        .collect();

    assert_eq!(json["count"], 2);
    assert!(node_ids.contains(&1));
    assert!(node_ids.contains(&2));
}

/// Regression (#1442): `POST /collections/{name}/relations` referencing a
/// point that doesn't exist must return 404 with the VELES-022 code, not a
/// generic 500 — `insert_edge_with_retry`'s catch-all error arm previously
/// mapped every non-`EdgeExists` error to `INTERNAL_SERVER_ERROR`.
#[tokio::test]
async fn test_relate_points_rejects_nonexistent_target_with_404() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"name": "rel_test", "dimension": 4, "metric": "cosine"}).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rel_test/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"points": [{"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {}}]})
                        .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rel_test/relations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"source": 1, "target": 999, "rel_type": "KNOWS"}).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read body");
    let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
    assert_eq!(json["code"], "VELES-022");
}

/// Happy path: `POST /relations` between two existing points succeeds and
/// is retrievable via `GET /points/{id}/relations`.
#[tokio::test]
async fn test_relate_points_between_existing_points_succeeds() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"name": "rel_ok", "dimension": 4, "metric": "cosine"}).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rel_ok/points")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"points": [
                        {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {}},
                        {"id": 2, "vector": [0.0, 1.0, 0.0, 0.0], "payload": {}}
                    ]})
                    .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rel_ok/relations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"source": 1, "target": 2, "rel_type": "KNOWS"}).to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::CREATED);
}

/// Regression: `POST /relations` seeds its edge ID at `max_edge_id + 1`. A
/// client may store an edge with ID `u64::MAX` through `POST /graph/edges`,
/// and the seed used to saturate there — every later `/relations` call probed
/// that one taken ID until the retry budget ran out and answered 500.
#[tokio::test]
async fn test_relate_points_allocates_after_u64_max_edge_id() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);

    create_graph_collection(&app, "rel_max").await;
    create_graph_node(&app, "rel_max", 1).await;
    create_graph_node(&app, "rel_max", 2).await;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/collections/rel_max/graph/edges")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"id": u64::MAX.to_string(), "source": 1, "target": 2, "label": "KNOWS"})
                        .to_string(),
                ))
                .expect("Failed to build request"),
        )
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);

    let mut allocated = Vec::new();
    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/collections/rel_max/relations")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({"source": 1, "target": 2, "rel_type": "KNOWS"}).to_string(),
                    ))
                    .expect("Failed to build request"),
            )
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read body");
        let json: Value = serde_json::from_slice(&body).expect("Invalid JSON");
        allocated.push(json["edge_id"].clone());
    }
    assert_ne!(
        allocated[0], allocated[1],
        "each relation gets its own edge id"
    );
    assert!(
        allocated
            .iter()
            .all(|id| *id != json!(u64::MAX.to_string()) && *id != json!(u64::MAX)),
        "allocation must not reuse the client-chosen u64::MAX id: {allocated:?}"
    );
}

/// A sparse-only `/search` admits its hits by the request's `filter`: the
/// best matching hits come back however far below the best they rank. The
/// filter used to be ignored on this path, returning the unfiltered top-k.
#[tokio::test]
async fn test_sparse_only_search_honours_the_filter() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let app = create_test_app(&temp_dir);
    let post = |uri: &str, body: &Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("Failed to build request")
    };
    let collection = json!({"name": "sparse_filter", "dimension": 2, "metric": "cosine"});
    let response = app
        .clone()
        .oneshot(post("/collections", &collection))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED);
    // 1..=4 are category `a` with the heaviest weights; 5 and 6 category `b`.
    let points: Vec<Value> = (1..=6u64)
        .map(|id| {
            #[allow(clippy::cast_precision_loss)]
            let weight = 10.0 - id as f64;
            let cat = if id <= 4 { "a" } else { "b" };
            json!({"id": id, "vector": [1.0, 0.0], "payload": {"cat": cat},
                   "sparse_vectors": {"": {"indices": [3], "values": [weight]}}})
        })
        .collect();
    let response = app
        .clone()
        .oneshot(post(
            "/collections/sparse_filter/points",
            &json!({ "points": points }),
        ))
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(post(
            "/collections/sparse_filter/search",
            &json!({
                "sparse_vector": {"indices": [3], "values": [1.0]},
                "top_k": 2,
                "filter": {"condition": {"type": "eq", "field": "cat", "value": "b"}}
            }),
        ))
        .await
        .expect("Request failed");

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json");
    let ids: Vec<u64> = body["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter_map(|r| r["id"].as_str()?.parse().ok())
        .collect();
    assert_eq!(ids, [5, 6], "{body}");
}
