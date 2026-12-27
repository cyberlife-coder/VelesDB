//! The EXPLAIN contract on REST, one table for every surface:
//! `conformance/explain_contract_cases.json` (`VELESQL_SPEC`, EXPLAIN).
//! `POST /query/explain` answers the plan-only and `analyze` columns,
//! `POST /query` with the statement text `EXPLAIN <sql>` the `text` column;
//! core decides every one of them, the server maps the outcome.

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
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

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

fn table() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/explain_contract_cases.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("test: read the table"))
        .expect("test: table JSON")
}

/// `docs` and `other`, as the table describes them.
fn fixture() -> (TempDir, Router, std::sync::Arc<velesdb_server::AppState>) {
    let dir = TempDir::new().expect("test: dir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert((1..=6_u8).map(|id| {
                let cat = if id.is_multiple_of(2) { "a" } else { "b" };
                Point::new(
                    u64::from(id),
                    vec![1.0, f32::from(id) * 0.1, 0.0, 0.0],
                    Some(json!({"cat": cat, "x": id})),
                )
            }))
            .expect("test: upsert");
        collection
            .add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
            .expect("test: add edge");
    }
    let (app, state) = create_full_app(db);
    (dir, app, state)
}

/// The class of a response, as the table names it; `refusal` are the words
/// of an `invalid` one.
fn class(status: StatusCode, body: &Value, refusal: Option<&str>) -> String {
    if status == StatusCode::OK {
        return "ok".to_string();
    }
    let text = body.to_string();
    let missing = status == StatusCode::NOT_FOUND && text.contains("VELESQL_COLLECTION_NOT_FOUND");
    let named = [
        (text.contains("VELESQL_PARAMETER_ERROR"), "unbound"),
        (missing, "missing"),
        (text.contains("EXPLAIN plans a read"), "write"),
        (text.contains("nothing to plan"), "nothing"),
        (refusal.is_some_and(|words| text.contains(words)), "invalid"),
        (status == StatusCode::BAD_REQUEST, "syntax"),
    ];
    named.iter().find(|(holds, _)| *holds).map_or_else(
        || format!("unexpected {status}: {text}"),
        |(_, class)| (*class).to_string(),
    )
}

#[tokio::test]
async fn every_rest_entry_point_answers_the_table() {
    let table = table();
    let (_dir, app, state) = fixture();
    let mut wrong = Vec::new();
    for case in table["cases"].as_array().expect("test: cases") {
        let (name, sql) = (&case["name"], case["sql"].as_str().expect("test: sql"));
        let params = case
            .get("params")
            .unwrap_or(&table["default_params"])
            .clone();
        let explain =
            |analyze: bool| json!({"query": sql, "params": params.clone(), "analyze": analyze});
        let (status, plan) = send(&app, "/query/explain", explain(false)).await;
        let (a_status, analyzed) = send(&app, "/query/explain", explain(true)).await;
        let text = json!({"query": format!("EXPLAIN {sql}"), "params": params});
        let (t_status, ran) = send(&app, "/query", text).await;
        let refusal = case["refusal"].as_str();
        for (entry, got) in [
            ("plan", class(status, &plan, refusal)),
            ("analyze", class(a_status, &analyzed, refusal)),
            ("text", class(t_status, &ran, refusal)),
        ] {
            if got != case[entry] {
                wrong.push(format!("{name} {entry}: {got}, table says {}", case[entry]));
            }
        }
        if let Some(expected) = case.get("actual_rows") {
            if analyzed["actual_stats"]["actual_rows"] != *expected {
                wrong.push(format!("{name} actual_rows: {}", analyzed["actual_stats"]));
            }
        }
        for collection in case["tree_mentions"].as_array().into_iter().flatten() {
            let named = collection.as_str().expect("test: name");
            if !plan["plan"].to_string().contains(named) {
                wrong.push(format!(
                    "{name} plan does not name {named}: {}",
                    plan["plan"]
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let docs = state
        .db
        .get_vector_collection("docs")
        .expect("docs still exists");
    assert_eq!(docs.len(), 6, "a case wrote to docs");
}
