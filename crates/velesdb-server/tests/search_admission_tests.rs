//! What a search route asks of the read gate, and what it does with the
//! answer: the operation it announces, the scope it applies, the counters it
//! moves, and the time it waits.
//!
//! The fixture is `docs`, five rows. The two of category `b` are the best
//! hits of every search here, so a search that drops its scope returns them
//! first.

mod common;

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use common::create_full_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::observer::{AccessDecision, AccessScope, QueryAccessContext, QueryOperationKind};
use velesdb_core::velesql::Parser;
use velesdb_core::DatabaseObserver;
use velesdb_server::AppState;

#[derive(Clone, Copy, Default)]
enum Rule {
    #[default]
    Allow,
    Deny,
    ScopeToA,
}

/// Answers by its rule, and keeps what it was asked and on which thread. With
/// a `hold` it answers only once that is released.
#[derive(Default)]
struct Policy {
    rule: Mutex<Rule>,
    asked: Mutex<Vec<(QueryOperationKind, ThreadId)>>,
    hold: Mutex<Option<Receiver<()>>>,
}

impl Policy {
    fn set(&self, rule: Rule) {
        *self.rule.lock().expect("test: rule") = rule;
    }

    /// Holds the answers back until the sender is dropped.
    fn hold(&self) -> Sender<()> {
        let (release, hold) = channel();
        *self.hold.lock().expect("test: hold") = Some(hold);
        release
    }

    fn take_asked(&self) -> Vec<(QueryOperationKind, ThreadId)> {
        std::mem::take(&mut *self.asked.lock().expect("test: asked"))
    }
}

impl DatabaseObserver for Policy {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        self.asked
            .lock()
            .expect("test: asked")
            .push((ctx.operation, std::thread::current().id()));
        if let Some(hold) = self.hold.lock().expect("test: hold").as_ref() {
            // Bounded, so a route that never gives up fails instead of hanging.
            let _ = hold.recv_timeout(Duration::from_secs(20));
        }
        let rule = *self.rule.lock().expect("test: rule");
        Ok(match rule {
            Rule::Allow => AccessDecision::Allow,
            Rule::Deny => {
                AccessDecision::Deny(velesdb_core::Error::AccessDenied("no reads".to_string()))
            }
            Rule::ScopeToA => {
                #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
                let mut scope = AccessScope::default();
                scope.filter = Parser::parse("SELECT * FROM docs WHERE cat = 'a'")
                    .expect("test: parse scope")
                    .select
                    .where_clause;
                AccessDecision::AllowWithScope(scope)
            }
        })
    }
}

async fn post(app: &Router, uri: &str, body: &Value) -> (StatusCode, Value) {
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

struct Fixture {
    app: Router,
    state: Arc<AppState>,
    policy: Arc<Policy>,
    _dir: TempDir,
}

async fn setup() -> Fixture {
    let dir = TempDir::new().expect("test: dir");
    let policy = Arc::new(Policy::default());
    let db = velesdb_core::Database::open_with_observer(dir.path(), policy.clone())
        .expect("test: open db");
    let (app, state) = create_full_app(db);
    let docs = json!({"name": "docs", "dimension": 2, "metric": "cosine"});
    let (status, answer) = post(&app, "/collections", &docs).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    // The further from `[1, 0]`, the longer the text and the lighter the
    // sparse weight: rows 4 and 5 lead every ranking.
    let rows: Vec<Value> = [
        (1, "a", 0.5, 3.0),
        (2, "a", 0.8, 2.0),
        (3, "a", 1.1, 1.0),
        (4, "b", 0.0, 9.0),
        (5, "b", 0.1, 8.0),
    ]
    .iter()
    .map(|&(id, cat, away, weight)| {
        let text = format!(
            "apple{}",
            " pear".repeat(if cat == "a" { id * 4 } else { 0 })
        );
        json!({"id": id, "vector": [1.0, away],
            "payload": {"cat": cat, "rank": id, "text": text},
            "sparse_vectors": {"": {"indices": [3], "values": [weight]}}})
    })
    .collect();
    let (status, answer) = post(&app, "/collections/docs/points", &json!({ "points": rows })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    policy.take_asked();
    Fixture {
        app,
        state,
        policy,
        _dir: dir,
    }
}

fn sorted_ids(answer: &Value) -> Vec<u64> {
    let results = answer["results"].as_array().expect("test: results");
    let mut ids: Vec<u64> = results
        .iter()
        .map(|row| {
            let id = &row["id"];
            id.as_u64()
                .or_else(|| id.as_str().and_then(|id| id.parse().ok()))
                .expect("test: an id")
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

fn dense() -> Value {
    json!({"vector": [1.0, 0.0], "top_k": 3})
}

fn sparse() -> Value {
    json!({"sparse_vector": {"indices": [3], "values": [1.0]}, "top_k": 3})
}

fn text() -> Value {
    json!({"query": "apple", "top_k": 3})
}

fn hybrid() -> Value {
    json!({"vector": [1.0, 0.0], "query": "apple", "top_k": 3, "vector_weight": 0.5})
}

/// Every shape of search that can apply a scope applies it: the rows out of
/// it, the best hits, never come back, and the caller's own filter narrows
/// what is left.
#[tokio::test]
async fn a_scoped_search_returns_no_row_out_of_its_scope() {
    let fixture = setup().await;
    fixture.policy.set(Rule::ScopeToA);
    let above_one = json!({"condition": {"type": "gt", "field": "rank", "value": 1}});
    let shapes = [
        ("search", dense()),
        ("search", with(dense(), "mode", json!("accurate"))),
        ("search", with(dense(), "ef_search", json!(64))),
        ("search", sparse()),
        ("search/ids", with(dense(), "mode", json!("accurate"))),
        ("search/ids", sparse()),
        ("search/text", text()),
        ("search/hybrid", hybrid()),
    ];
    let mut wrong = Vec::new();
    for (path, body) in shapes {
        for (body, expected) in [
            (body.clone(), vec![1, 2, 3]),
            (with(body, "filter", above_one.clone()), vec![2, 3]),
        ] {
            let uri = format!("/collections/docs/{path}");
            let (status, answer) = post(&fixture.app, &uri, &body).await;
            if status != StatusCode::OK || sorted_ids(&answer) != expected {
                wrong.push(format!("{path} {body}: {status} {answer}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The gate hears what the search is, away from the async workers: an
/// observer that waits on its audit log must not stop the server.
#[tokio::test]
async fn a_search_announces_what_it_is_from_a_blocking_thread() {
    let fixture = setup().await;
    let both = with(dense(), "sparse_vector", sparse()["sparse_vector"].clone());
    let searches = json!({"searches": [dense()]});
    let vectors = json!({"vectors": [[1.0, 0.0]], "top_k": 3});
    let expected = [
        ("search", dense(), QueryOperationKind::VectorSearch),
        ("search", sparse(), QueryOperationKind::VectorSearch),
        ("search", both, QueryOperationKind::HybridSearch),
        ("search/ids", dense(), QueryOperationKind::VectorSearch),
        ("search/text", text(), QueryOperationKind::TextSearch),
        ("search/hybrid", hybrid(), QueryOperationKind::HybridSearch),
        ("search/batch", searches, QueryOperationKind::VectorSearch),
        ("search/multi", vectors, QueryOperationKind::VectorSearch),
    ];
    for (path, body, kind) in expected {
        let uri = format!("/collections/docs/{path}");
        let (status, answer) = post(&fixture.app, &uri, &body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let asked = fixture.policy.take_asked();
        assert_eq!(asked.len(), 1, "{path}");
        assert_eq!(asked[0].0, kind, "{path}");
        assert_ne!(asked[0].1, std::thread::current().id(), "{path}");
    }
}

/// One status of `velesdb_queries_total`, as `GET /metrics` exports it.
fn queries(state: &AppState, status: &str) -> u64 {
    let key = format!("velesdb_queries_total{{status=\"{status}\"}} ");
    let exposition = state.operational_metrics.export_prometheus();
    exposition
        .lines()
        .find_map(|line| line.strip_prefix(&key))
        .and_then(|value| value.parse().ok())
        .expect("test: a counter")
}

/// A refused search is an error, and takes nothing from the successes: a
/// counter that goes down reads as a restart of the server.
#[tokio::test]
async fn a_refused_search_leaves_the_success_counter_alone() {
    let fixture = setup().await;
    let searches = json!({"searches": [dense()]});
    let vectors = json!({"vectors": [[1.0, 0.0]], "top_k": 3});
    for (path, body) in [
        ("search", dense()),
        ("search/ids", dense()),
        ("search/text", text()),
        ("search/hybrid", hybrid()),
        ("search/batch", searches),
        ("search/multi", vectors),
    ] {
        let uri = format!("/collections/docs/{path}");
        fixture.policy.set(Rule::Allow);
        let (status, answer) = post(&fixture.app, &uri, &body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let (good, bad) = (
            queries(&fixture.state, "success"),
            queries(&fixture.state, "error"),
        );
        fixture.policy.set(Rule::Deny);
        let (status, answer) = post(&fixture.app, &uri, &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
        assert_eq!(queries(&fixture.state, "success"), good, "{path}");
        assert_eq!(queries(&fixture.state, "error"), bad + 1, "{path}");
    }
}

/// `timeout_ms` runs from the start of the request: a gate that does not
/// answer in time is a `408`, the same for a collection that does not exist.
#[tokio::test]
async fn a_gate_slower_than_the_requests_budget_is_a_timeout() {
    let fixture = setup().await;
    let body = with(dense(), "timeout_ms", json!(30));
    let release = fixture.policy.hold();
    let mut answers = Vec::new();
    for collection in ["docs", "gone"] {
        for path in ["search", "search/ids"] {
            let uri = format!("/collections/{collection}/{path}");
            answers.push((uri.clone(), post(&fixture.app, &uri, &body).await));
        }
    }
    drop(release);
    for (uri, (status, answer)) in &answers {
        assert_eq!(*status, StatusCode::REQUEST_TIMEOUT, "{uri}: {answer}");
        assert_eq!(answer["code"], "VELES-027", "{uri}");
        assert_eq!(answer, &answers[0].1 .1, "{uri}");
    }
}

/// `rrf_k` reaches the fusion of a filtered hybrid search as it does an
/// unfiltered one's: a larger constant gives lower scores.
#[tokio::test]
async fn a_filtered_hybrid_search_uses_its_rrf_k() {
    let fixture = setup().await;
    let filter = json!({"condition": {"type": "eq", "field": "cat", "value": "a"}});
    for body in [hybrid(), with(hybrid(), "filter", filter)] {
        let mut best = Vec::new();
        for rrf_k in [1, 1000] {
            let body = with(body.clone(), "rrf_k", json!(rrf_k));
            let (status, answer) =
                post(&fixture.app, "/collections/docs/search/hybrid", &body).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            best.push(answer["results"][0]["score"].as_f64().expect("test: score"));
        }
        assert!(best[0] > 10.0 * best[1], "{body}: {best:?}");
    }
}

/// A `sparse_index` that names none of the `sparse_vectors` sent is refused.
/// Dropping the sparse vector would answer a question nobody asked.
#[tokio::test]
async fn a_sparse_index_that_names_no_vector_sent_is_refused() {
    let fixture = setup().await;
    let named = json!({"sparse_vectors": {"title": {"indices": [3], "values": [1.0]}},
        "sparse_index": "body", "top_k": 3});
    for body in [with(named.clone(), "vector", json!([1.0, 0.0])), named] {
        for path in ["search", "search/ids"] {
            let uri = format!("/collections/docs/{path}");
            let (status, answer) = post(&fixture.app, &uri, &body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {answer}");
            let error = answer["error"].as_str().expect("test: an error");
            assert!(error.contains("'body'"), "{path} {body}: {error}");
        }
    }
}
