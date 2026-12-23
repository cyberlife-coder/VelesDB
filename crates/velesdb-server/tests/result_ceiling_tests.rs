//! The result ceiling (`search.max_results`) over REST: one owner, core,
//! answers every request above it with its own `VELES-027`, whatever the
//! size; the server keeps no copy of the bound.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use common::create_full_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::{Database, Point, VelesConfig};

const ROWS: u64 = 60;

/// The production router over a database whose ceiling is `cap`, holding a
/// collection `c` of [`ROWS`] points.
fn ceiled_app(cap: usize) -> (TempDir, Router) {
    let dir = TempDir::new().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.search.max_results = cap;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("c", 4, velesdb_core::DistanceMetric::Cosine)
        .expect("test: create");
    let points = (1..=ROWS).map(|id| {
        let x = f32::from(u16::try_from(id).expect("test: small"));
        Point::new(id, vec![1.0, x, 0.5, 0.25], Some(json!({"n": id})))
    });
    db.get_vector_collection("c")
        .expect("test: collection")
        .upsert(points.collect::<Vec<_>>())
        .expect("test: upsert");
    let (router, _state) = create_full_app(db);
    (dir, router)
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("test: request");
    let response = app.clone().oneshot(request).await.expect("test: response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// `message` names the ceiling `cap` it refuses above, and both ways out:
/// asking for less, and raising it.
fn assert_ceiling_remedy(context: &str, message: &str, cap: usize) {
    for part in [
        format!("search.max_results ({cap})"),
        format!("ask for at most {cap}"),
        "raise search.max_results (at most 10000) in the configuration".to_owned(),
    ] {
        assert!(message.contains(&part), "{context}: no {part:?}: {message}");
    }
}

/// `body` is core's ceiling refusal: `VELES-027`, with its remedy.
fn assert_ceiling_refusal(context: &str, status: StatusCode, body: &Value, cap: usize) {
    assert_eq!(body["code"], "VELES-027", "{context}: {status} {body}");
    assert_ceiling_remedy(context, body["error"].as_str().unwrap_or_default(), cap);
}

/// A scroll page above the ceiling is core's refusal at every size: the
/// server keeps no bound of its own (it used to answer above 10 000 with
/// its own message, and core above the ceiling).
#[tokio::test]
async fn a_scroll_page_above_the_ceiling_is_cores_refusal_at_every_size() {
    let (_dir, app) = ceiled_app(50);
    for batch_size in [51_u64, 10_000, 10_001, 200_000] {
        let (status, body) = post(
            &app,
            "/collections/c/points/scroll",
            json!({"batch_size": batch_size}),
        )
        .await;
        assert_ceiling_refusal(&format!("batch_size {batch_size}"), status, &body, 50);
    }
    let (status, body) = post(
        &app,
        "/collections/c/points/scroll",
        json!({"batch_size": 50}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["points"].as_array().map(Vec::len), Some(50));
    let (status, body) = post(
        &app,
        "/collections/c/points/scroll",
        json!({"batch_size": 0}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// A scroll that names no `batch_size` pages within the ceiling: a default
/// is not a request (it used to page 100 rows and be refused under a lower
/// ceiling).
#[tokio::test]
async fn a_scroll_without_a_batch_size_pages_within_the_ceiling() {
    let (_dir, app) = ceiled_app(50);
    let (status, body) = post(&app, "/collections/c/points/scroll", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["points"].as_array().map(Vec::len), Some(50));
    let cursor = body["next_cursor"].clone();
    let (status, body) = post(
        &app,
        "/collections/c/points/scroll",
        json!({"cursor": cursor}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["points"].as_array().map(Vec::len), Some(10));
}

/// `body` is the database's refusal of a statement's `LIMIT` above its
/// ceiling of 1000: `VELES-027` with its remedy, under the endpoint's `code`.
fn assert_statement_refusal(context: &str, status: StatusCode, body: &Value, code: &str) {
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{context}: {body}"
    );
    assert_eq!(body["error"]["code"], code, "{context}: {body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("VELES-027"), "{context}: {body}");
    assert_ceiling_remedy(context, message, 1000);
}

/// On a database the server serves, the database alone answers a statement's
/// `LIMIT`: above its ceiling that is its `VELES-027` however large — the
/// server used to answer one above 100,000 with the validator's `V024`.
#[tokio::test]
async fn a_statement_limit_above_the_ceiling_is_the_databases_refusal_at_every_size() {
    let (_dir, app) = ceiled_app(1000);
    for limit in [1001_u64, 200_000] {
        for (uri, sql, code) in [
            (
                "/query",
                format!("SELECT * FROM c LIMIT {limit}"),
                "VELESQL_EXECUTION_ERROR",
            ),
            (
                "/aggregate",
                format!("SELECT n, COUNT(*) FROM c GROUP BY n LIMIT {limit}"),
                "VELESQL_AGGREGATION_ERROR",
            ),
            (
                "/query",
                format!("MATCH (x) RETURN x LIMIT {limit}"),
                "VELESQL_EXECUTION_ERROR",
            ),
        ] {
            let (status, body) = post(&app, uri, json!({"query": sql, "collection": "c"})).await;
            assert_statement_refusal(&format!("{uri} {sql}"), status, &body, code);
        }
    }
}

/// `EXPLAIN` hands back a plan, never rows, so the ceiling does not measure
/// it, with or without `analyze`; a `LIMIT` above what any engine returns is
/// a statement the database's validator refuses.
#[tokio::test]
async fn explain_answers_a_limit_as_the_database_does() {
    let (_dir, app) = ceiled_app(1000);
    for analyze in [false, true] {
        let explain = |limit: u64| json!({"query": format!("SELECT * FROM c LIMIT {limit}"), "analyze": analyze});
        let (status, body) = post(&app, "/query/explain", explain(1001)).await;
        assert_eq!(status, StatusCode::OK, "analyze {analyze}: {body}");
        let (status, body) = post(&app, "/query/explain", explain(200_000)).await;
        let remedy = "LIMIT 200000 asks for more; ask for at most 100000 rows (MAX_SELECT_LIMIT)";
        assert_v024(&format!("analyze {analyze}"), status, &body, remedy);
    }
}

/// `body` is the validator's `V024`, answered as every other `V0xx` is: its
/// message, and its `remedy` as the hint.
fn assert_v024(context: &str, status: StatusCode, body: &Value, remedy: &str) {
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{context}: {body}"
    );
    let error = &body["error"];
    assert_eq!(
        error["code"], "VELESQL_VALIDATION_ERROR",
        "{context}: {body}"
    );
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("[V024]"), "{context}: {body}");
    assert_eq!(error["hint"], remedy, "{context}");
}

/// A page that holds its rows past row 100,000 is refused as any statement
/// the validator refuses, on every endpoint that runs one.
#[tokio::test]
async fn a_ranked_page_past_the_deepest_row_is_a_validation_error() {
    let (_dir, app) = ceiled_app(1000);
    let page = "LIMIT 10 OFFSET 99995";
    let remedy = "OFFSET 99995 with LIMIT 10 reads past row 100000, the deepest row a \
                  ranked, fused, reshaped or reordered page holds (MAX_SELECT_LIMIT): page \
                  with a filter, or by id";
    for (uri, sql) in [
        ("/query", format!("SELECT * FROM c ORDER BY n {page}")),
        (
            "/query",
            format!("SELECT n, COUNT(*) FROM c GROUP BY n {page}"),
        ),
        (
            "/aggregate",
            format!("SELECT n, COUNT(*) FROM c GROUP BY n {page}"),
        ),
        (
            "/query/explain",
            format!("SELECT * FROM c ORDER BY n {page}"),
        ),
    ] {
        let (status, body) = post(&app, uri, json!({ "query": sql })).await;
        assert_v024(&format!("{uri} {sql}"), status, &body, remedy);
    }
}

/// Every refusal of the validator comes back with the remedy the validator
/// gives for it, on each endpoint that runs or plans the statement.
#[tokio::test]
async fn a_validation_error_carries_the_validators_own_remedy() {
    let (_dir, app) = ceiled_app(1000);
    let near = "SELECT * FROM c WHERE vector NEAR $v";
    for (sql, remedy) in [
        ("SELECT similarity() FROM c WHERE n = 1".to_owned(), "NEAR"),
        (format!("{near} WITH (mode = 'zzz')"), "'balanced'"),
        (
            format!("{near} WITH (ef_search = 1)"),
            "between 16 and 4096",
        ),
        (
            "SELECT * FROM c WHERE similarity(vector, $v) > 0.5 OR similarity(vector, $v) > 0.7"
                .to_owned(),
            "AND",
        ),
    ] {
        let parsed = velesdb_core::velesql::Parser::parse(&sql).expect("test: parse");
        let refusal = velesdb_core::velesql::QueryValidator::validate(&parsed)
            .expect_err("test: the validator refuses it");
        assert!(refusal.suggestion.contains(remedy), "{sql}: {refusal}");
        for uri in ["/query", "/query/explain"] {
            let request = json!({"query": sql, "params": {"v": [1.0, 0.0, 0.0, 0.0]}});
            let (status, body) = post(&app, uri, request).await;
            let context = format!("{uri} {sql}: {body}");
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{context}");
            let error = &body["error"];
            assert_eq!(error["code"], "VELESQL_VALIDATION_ERROR", "{context}");
            assert_eq!(error["message"], refusal.to_string(), "{context}");
            assert_eq!(error["hint"], refusal.suggestion, "{context}");
        }
    }
}

/// `SELECT EDGES` is a read by core's statement kind, so `/query` runs it as
/// one: a refusal comes back as a read's (`VELESQL_EXECUTION_ERROR`), not a
/// write's (`VELESQL_MUTATION_ERROR`, as it used to).
#[tokio::test]
async fn select_edges_is_routed_as_a_read() {
    let (_dir, app) = ceiled_app(1000);
    for limit in [1001_u64, 200_000] {
        let sql = format!("SELECT EDGES FROM c LIMIT {limit}");
        let (status, body) = post(&app, "/query", json!({"query": sql})).await;
        assert_statement_refusal(&sql, status, &body, "VELESQL_EXECUTION_ERROR");
    }
    let (status, body) = post(
        &app,
        "/query",
        json!({"query": "SELECT EDGES FROM c LIMIT 5"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
