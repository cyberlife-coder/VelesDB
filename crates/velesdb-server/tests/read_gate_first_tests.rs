//! Every read route asks the read gate before it says anything of the
//! collection it was given. A caller denied every read gets one answer,
//! whether the collection is there, open in another process or not there, and
//! whether the request fits it: a `404`, a `503` or a dimension in the answer
//! would tell the caller what the policy keeps from it.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use common::create_full_app;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use velesdb_core::observer::{AccessDecision, AccessScope, QueryAccessContext};
use velesdb_core::velesql::Parser;
use velesdb_core::DatabaseObserver;

/// Allows every read until it is told to refuse or to scope them, and counts
/// how often it is asked.
#[derive(Default)]
struct Policy {
    denies: AtomicBool,
    scopes: AtomicBool,
    asked: AtomicUsize,
}

impl DatabaseObserver for Policy {
    fn on_query_request(&self, _: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.denies.load(Ordering::SeqCst) {
            let refusal = velesdb_core::Error::AccessDenied("no reads".to_string());
            return Ok(AccessDecision::Deny(refusal));
        }
        if !self.scopes.load(Ordering::SeqCst) {
            return Ok(AccessDecision::Allow);
        }
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let mut scope = AccessScope::default();
        scope.filter = Parser::parse("SELECT * FROM docs WHERE cat = 'a'")
            .expect("test: parse scope")
            .select
            .where_clause;
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

async fn send(app: &Router, method: &str, uri: &str, body: Option<&Value>) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .expect("test: build request");
    let response = app.clone().oneshot(request).await.expect("test: request");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The data directory, and the lock another process has on `held` in it.
struct Place {
    _held: std::fs::File,
    _dir: TempDir,
}

/// A directory whose collection `held`, of dimension 4, is open elsewhere.
fn place() -> (Place, std::path::PathBuf) {
    let dir = TempDir::new().expect("test: dir");
    let held = dir.path().join("held");
    let metric = velesdb_core::DistanceMetric::Cosine;
    let mode = velesdb_core::StorageMode::Full;
    let created = velesdb_core::VectorCollection::create(held.clone(), "held", 4, metric, mode);
    drop(created.expect("test: collection"));
    let lock = std::fs::File::create(held.join("collection.lock")).expect("test: lock file");
    lock.lock().expect("test: lock");
    let path = dir.path().to_path_buf();
    let place = Place {
        _held: lock,
        _dir: dir,
    };
    (place, path)
}

/// An app over `docs`, one row of dimension 4, `notes`, a metadata
/// collection, `links`, a graph of dimension 4 with one node, and `held`,
/// which another process has open.
async fn setup() -> (Place, Router, Arc<Policy>) {
    let (place, dir) = place();
    let policy = Arc::new(Policy::default());
    let db =
        velesdb_core::Database::open_with_observer(&dir, policy.clone()).expect("test: open db");
    let (app, _state) = create_full_app(db);
    let graph =
        json!({"collection_type": "graph", "name": "links", "dimension": 4, "metric": "cosine"});
    let notes = json!({"collection_type": "metadata_only", "name": "notes"});
    let docs = json!({"name": "docs", "dimension": 4, "metric": "cosine"});
    for body in [docs, graph, notes] {
        let (status, answer) = send(&app, "POST", "/collections", Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }
    let row = json!({"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"cat": "a", "text": "x"},
        "sparse_vectors": {"": {"indices": [0], "values": [1.0]}}});
    let rows = json!({ "points": [row] });
    let (status, answer) = send(&app, "POST", "/collections/docs/points", Some(&rows)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let node = json!({"payload": {"k": 1}});
    let uri = "/collections/links/graph/nodes/1/payload";
    let (status, answer) = send(&app, "PUT", uri, Some(&node)).await;
    assert!(status.is_success(), "{answer}");
    (place, app, policy)
}

/// A read route: its method, its path after the collection's, and its body.
type Read = (&'static str, &'static str, Option<Value>);

/// Every read route, for query vectors of dimension `dim`.
fn reads(dim: usize) -> Vec<Read> {
    let mut reads = searches(dim);
    reads.extend(plain_reads());
    reads
}

/// The routes that take a query.
fn searches(dim: usize) -> Vec<Read> {
    let vector = vec![1.0; dim];
    let sparse = json!({"indices": [0], "values": [1.0]});
    let filter = json!({"condition": {"type": "eq", "field": "cat", "value": "a"}});
    vec![
        (
            "POST",
            "search",
            Some(json!({"vector": vector, "top_k": 1})),
        ),
        (
            "POST",
            "search",
            Some(json!({"sparse_vector": sparse, "top_k": 1})),
        ),
        (
            "POST",
            "search",
            Some(json!({"vector": vector, "sparse_vector": sparse, "top_k": 1})),
        ),
        (
            "POST",
            "search",
            Some(json!({"vector": vector, "top_k": 1, "mode": "no-such-mode"})),
        ),
        (
            "POST",
            "search/ids",
            Some(json!({"vector": vector, "top_k": 1})),
        ),
        (
            "POST",
            "search/ids",
            Some(json!({"vector": vector, "top_k": 1, "filter": filter})),
        ),
        (
            "POST",
            "search/text",
            Some(json!({"query": "x", "top_k": 1})),
        ),
        (
            "POST",
            "search/hybrid",
            Some(json!({"vector": vector, "query": "x", "top_k": 1, "vector_weight": 0.5})),
        ),
        (
            "POST",
            "search/batch",
            Some(json!({"searches": [{"vector": vector, "top_k": 1}]})),
        ),
        (
            "POST",
            "search/multi",
            Some(json!({"vectors": [vector], "top_k": 1})),
        ),
        (
            "POST",
            "search/multi/ids",
            Some(json!({"vectors": [vector], "top_k": 1})),
        ),
        (
            "POST",
            "match",
            Some(json!({"query": "MATCH (a) RETURN a LIMIT 1", "params": {}})),
        ),
        (
            "POST",
            "graph/search",
            Some(json!({"vector": vector, "top_k": 1})),
        ),
    ]
}

/// The routes that name rows, edges or the collection alone.
fn plain_reads() -> Vec<Read> {
    vec![
        ("GET", "points/1", None),
        ("POST", "points/scroll", Some(json!({"batch_size": 1}))),
        ("GET", "points/1/relations", None),
        ("GET", "indexes", None),
        ("GET", "", None),
        ("GET", "empty", None),
        ("GET", "config", None),
        ("GET", "sanity", None),
        ("GET", "stats", None),
        ("GET", "diagnostics", None),
        ("GET", "graph/edges?label=L", None),
        ("GET", "graph/edges/count", None),
        ("GET", "graph/nodes", None),
        ("GET", "graph/nodes/1/edges", None),
        ("GET", "graph/nodes/1/payload", None),
        ("GET", "graph/nodes/1/degree", None),
        ("POST", "graph/traverse", Some(json!({"source": 1}))),
        (
            "POST",
            "graph/traverse/parallel",
            Some(json!({"sources": [1]})),
        ),
        ("GET", "graph/traverse/stream?start_node=1", None),
    ]
}

fn uri(collection: &str, path: &str) -> String {
    match path {
        "" => format!("/collections/{collection}"),
        _ => format!("/collections/{collection}/{path}"),
    }
}

#[tokio::test]
async fn a_denied_caller_gets_one_answer_whatever_it_names() {
    let (_dir, app, policy) = setup().await;
    policy.denies.store(true, Ordering::SeqCst);
    for dim in [4, 3] {
        for (method, path, body) in reads(dim) {
            for collection in ["docs", "links", "notes", "gone", "held"] {
                let uri = uri(collection, path);
                let (status, answer) = send(&app, method, &uri, body.as_ref()).await;
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{method} {uri} {body:?}: {answer}"
                );
                let answer: Value = serde_json::from_str(&answer).expect("test: json");
                assert_eq!(answer["code"], "VELES-037", "{method} {uri}");
                let said = answer["error"].as_str().expect("test: a message");
                assert!(said.contains("no reads"), "{method} {uri}: {said}");
                assert!(!said.contains("dimension"), "{method} {uri}: {said}");
            }
        }
    }
}

/// The routes that take a statement, which names the collection it reads.
fn statements(collection: &str) -> [(&'static str, Value); 5] {
    let rows = json!({"query": format!("SELECT * FROM {collection} LIMIT 1")});
    let count = json!({"query": format!("SELECT COUNT(*) FROM {collection}")});
    let nodes = json!({"query": "MATCH (a) RETURN a LIMIT 1", "collection": collection});
    [
        ("/query", rows.clone()),
        ("/query", nodes),
        ("/query", count.clone()),
        ("/aggregate", count),
        ("/query/explain", rows),
    ]
}

/// As the reads of one collection: nothing of it is told by the refusal of a
/// statement.
#[tokio::test]
async fn a_denied_statement_gets_one_answer_whatever_it_names() {
    let (_dir, app, policy) = setup().await;
    policy.denies.store(true, Ordering::SeqCst);
    for collection in ["docs", "links", "notes", "gone", "held"] {
        for (uri, body) in statements(collection) {
            let (status, answer) = send(&app, "POST", uri, Some(&body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {body}: {answer}");
            let answer: Value = serde_json::from_str(&answer).expect("test: json");
            let details = &answer["error"]["details"];
            assert_eq!(
                details["engine_code"], "VELES-037",
                "{uri} {body}: {answer}"
            );
        }
    }
}

/// The question is asked once a read, on the routes that serve it and on the
/// ones that find nothing: an observer that audits counts reads by it.
#[tokio::test]
async fn a_read_asks_the_gate_once() {
    let (_dir, app, policy) = setup().await;
    let mut wrong = Vec::new();
    for (method, path, body) in reads(4) {
        for collection in ["docs", "links", "gone", "held"] {
            let uri = uri(collection, path);
            let before = policy.asked.load(Ordering::SeqCst);
            let (status, answer) = send(&app, method, &uri, body.as_ref()).await;
            let asked = policy.asked.load(Ordering::SeqCst) - before;
            let served = match collection {
                "gone" => status == StatusCode::NOT_FOUND && answer.contains("VELES-002"),
                "held" => status == StatusCode::SERVICE_UNAVAILABLE && answer.contains("VELES-041"),
                _ => true,
            };
            if asked != 1 || !served {
                wrong.push(format!(
                    "{method} {uri} {body:?}: asked {asked}, {status} {answer}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A read that cannot apply a scope is refused within one, before anything is
/// said of the collection; the others answer as they do for anyone.
#[tokio::test]
async fn a_scoped_caller_is_refused_a_read_that_applies_no_scope_first() {
    let (_dir, app, policy) = setup().await;
    policy.scopes.store(true, Ordering::SeqCst);
    let narrowed = ["search/text", "search/hybrid", "points/1", "points/scroll"];
    for (method, path, body) in reads(3) {
        let both = body.as_ref().is_some_and(|body| {
            body.get("vector").is_some() && body.get("sparse_vector").is_some()
        });
        let filtered = body
            .as_ref()
            .is_some_and(|body| body.get("filter").is_some());
        if narrowed.contains(&path) || filtered || (path == "search" && !both) {
            continue;
        }
        for collection in ["docs", "links", "gone", "held"] {
            let uri = uri(collection, path);
            let (status, answer) = send(&app, method, &uri, body.as_ref()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}: {answer}");
            assert!(!answer.contains("dimension"), "{method} {uri}: {answer}");
            assert!(!answer.contains(collection), "{method} {uri}: {answer}");
        }
    }
}
