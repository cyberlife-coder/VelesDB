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
    Panic,
}

/// What an observer that panics says.
const SECRET: &str = "the tenant of the caller";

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
            Rule::Panic => panic!("{SECRET}"),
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

/// `timeout_ms` runs from the start of the request, on every route: a gate
/// that does not answer in time is a `408`, the same for a collection that
/// does not exist.
#[tokio::test]
async fn a_gate_slower_than_the_requests_budget_is_a_timeout() {
    let fixture = setup().await;
    let release = fixture.policy.hold();
    let mut answers = Vec::new();
    for collection in ["docs", "gone"] {
        for (path, body) in every_route() {
            let uri = format!("/collections/{collection}/{path}");
            let body = with(body, "timeout_ms", json!(30));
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

/// Each search route, with a body it answers.
fn every_route() -> [(&'static str, Value); 7] {
    let vectors = json!({"vectors": [[1.0, 0.0]], "top_k": 3});
    [
        ("search", dense()),
        ("search/ids", dense()),
        ("search/text", text()),
        ("search/hybrid", hybrid()),
        ("search/batch", json!({"searches": [dense()]})),
        ("search/multi", vectors.clone()),
        ("search/multi/ids", vectors),
    ]
}

/// A field a batch would read and not apply to its entry is refused, the
/// entry named: its answer would pass for one that did.
#[tokio::test]
async fn a_batch_entry_with_a_field_not_applied_is_refused() {
    let fixture = setup().await;
    for (field, value) in [
        ("mode", json!("accurate")),
        ("ef_search", json!(256)),
        ("timeout_ms", json!(50)),
        ("fusion", json!({"strategy": "rrf"})),
        ("sparse_vector", json!({"0": 1.0})),
        ("sparse_vectors", json!({"title": {"0": 1.0}})),
        ("sparse_index", json!("title")),
    ] {
        let body = json!({"searches": [dense(), with(dense(), field, value)]});
        let (status, answer) = post(&fixture.app, "/collections/docs/search/batch", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {answer}");
        let said = answer["error"].as_str().unwrap_or_default();
        assert!(
            said.contains("index 1") && said.contains(&format!("'{field}'")),
            "{said}"
        );
    }
}

/// An observer that panics is the server's fault, and what it says stays in
/// the server's log.
#[tokio::test]
async fn the_words_of_a_gate_that_panics_are_not_answered() {
    let fixture = setup().await;
    fixture.policy.set(Rule::Panic);
    for (path, body) in every_route() {
        let uri = format!("/collections/docs/{path}");
        let (status, answer) = post(&fixture.app, &uri, &body).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {answer}"
        );
        assert!(!answer.to_string().contains(SECRET), "{path}: {answer}");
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

/// The rows a sparse search ranks first in the default index are the last of
/// `title`.
async fn title_index(fixture: &Fixture) {
    let rows: Vec<Value> = (1..=5)
        .map(|id| {
            json!({"id": id, "vector": [1.0, 0.0], "sparse_vectors": {
                "": {"indices": [3], "values": [id]},
                "title": {"indices": [3], "values": [10 - id]}}})
        })
        .collect();
    let uri = "/collections/docs/points";
    let (status, answer) = post(&fixture.app, uri, &json!({ "points": rows })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// A sparse vector is searched in the index of its name, given once or twice.
#[tokio::test]
async fn a_sparse_vector_is_searched_in_the_index_it_names() {
    let fixture = setup().await;
    title_index(&fixture).await;
    let one = json!({"indices": [3], "values": [1.0]});
    let (default, title) = (vec![4, 5], vec![1, 2]);
    let shapes = [
        (json!({"sparse_vector": one}), &default),
        (
            json!({"sparse_vector": one, "sparse_vectors": {}}),
            &default,
        ),
        (
            json!({"sparse_vector": one, "sparse_index": "title"}),
            &title,
        ),
        (json!({"sparse_vectors": {"title": one}}), &title),
        (
            json!({"sparse_vectors": {"title": one}, "sparse_index": "title"}),
            &title,
        ),
        (
            json!({"sparse_vectors": {"": one, "title": one}, "sparse_index": "title"}),
            &title,
        ),
        (
            json!({"sparse_vectors": {"": one, "title": one}, "sparse_index": ""}),
            &default,
        ),
    ];
    for (body, expected) in shapes {
        let alone = with(body.clone(), "top_k", json!(2));
        // Every row has the same dense vector: the sparse half decides.
        let fusion = json!({"strategy": "rsf", "dense_w": 0.0, "sparse_w": 1.0});
        let both = with(alone.clone(), "vector", json!([1.0, 0.0]));
        for body in [alone, with(both, "fusion", fusion)] {
            for path in ["search", "search/ids"] {
                let uri = format!("/collections/docs/{path}");
                let (status, answer) = post(&fixture.app, &uri, &body).await;
                assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
                assert_eq!(&sorted_ids(&answer), expected, "{path} {body}");
            }
        }
    }
}

/// A request that leaves in doubt which sparse vector to search with is
/// refused, and counted an error. Dropping one would answer a question nobody
/// asked.
#[tokio::test]
async fn a_sparse_vector_that_would_be_dropped_is_refused() {
    let fixture = setup().await;
    title_index(&fixture).await;
    let one = json!({"indices": [3], "values": [1.0]});
    let shapes = [
        (json!({"sparse_index": "title"}), "'title'"),
        (
            json!({"sparse_index": "title", "sparse_vectors": {}}),
            "'title'",
        ),
        (
            json!({"sparse_index": "body", "sparse_vectors": {"title": one}}),
            "'body'",
        ),
        (
            json!({"sparse_vectors": {"": one, "title": one}}),
            "'sparse_index'",
        ),
        (
            json!({"sparse_vector": one, "sparse_vectors": {"title": one}}),
            "Both",
        ),
        (
            json!({"sparse_vector": one, "sparse_vectors": {"title": one}, "sparse_index": "title"}),
            "Both",
        ),
    ];
    for (body, named) in shapes {
        for body in [with(body.clone(), "vector", json!([1.0, 0.0])), body] {
            for path in ["search", "search/ids", "search/batch"] {
                let sent = match path {
                    "search/batch" => {
                        json!({ "searches": [with(body.clone(), "vector", json!([1.0, 0.0]))] })
                    }
                    _ => body.clone(),
                };
                let named = if path == "search/batch" {
                    "index 0"
                } else {
                    named
                };
                let uri = format!("/collections/docs/{path}");
                let bad = queries(&fixture.state, "error");
                let (status, answer) = post(&fixture.app, &uri, &sent).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {answer}");
                let error = answer["error"].as_str().expect("test: an error");
                assert!(error.contains(named), "{path} {body}: {error}");
                assert_eq!(queries(&fixture.state, "error"), bad + 1, "{path} {body}");
            }
        }
    }
}

/// `velesdb_queries_by_type`, vector then hybrid.
fn by_type(state: &AppState) -> [u64; 2] {
    let exposition = state.operational_metrics.export_prometheus();
    ["vector", "hybrid"].map(|kind| {
        let key = format!("velesdb_queries_by_type{{type=\"{kind}\"}} ");
        exposition
            .lines()
            .find_map(|line| line.strip_prefix(&key))
            .and_then(|value| value.parse().ok())
            .expect("test: a counter")
    })
}

/// Every search is counted under what it is, refused or not, and one that
/// names no collection is an error as any other.
#[tokio::test]
async fn a_search_is_counted_under_what_it_is() {
    let fixture = setup().await;
    let searches = json!({"searches": [dense()]});
    let vectors = json!({"vectors": [[1.0, 0.0]], "top_k": 3});
    for (path, body, counted) in [
        ("search", dense(), [1, 0]),
        ("search/ids", dense(), [1, 0]),
        ("search/text", text(), [0, 0]),
        ("search/hybrid", hybrid(), [0, 1]),
        ("search/batch", searches, [1, 0]),
        ("search/multi", vectors, [1, 0]),
    ] {
        for rule in [Rule::Allow, Rule::Deny] {
            fixture.policy.set(rule);
            let before = by_type(&fixture.state);
            post(&fixture.app, &format!("/collections/docs/{path}"), &body).await;
            let after = by_type(&fixture.state);
            let moved = [after[0] - before[0], after[1] - before[1]];
            assert_eq!(moved, counted, "{path}");
        }
        fixture.policy.set(Rule::Allow);
        let errors = queries(&fixture.state, "error");
        let before = by_type(&fixture.state);
        let uri = format!("/collections/gone/{path}");
        let (status, answer) = post(&fixture.app, &uri, &body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {answer}");
        let after = by_type(&fixture.state);
        let moved = [after[0] - before[0], after[1] - before[1]];
        assert_eq!(moved, counted, "{path}");
        assert_eq!(queries(&fixture.state, "error"), errors + 1, "{path}");
    }
}
