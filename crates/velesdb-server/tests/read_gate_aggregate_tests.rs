//! The REST read surfaces that read a collection's rows outside a search —
//! `/aggregate`, aggregates sent to `/query`, `GET .../points/{id}` and
//! `POST .../points/scroll` — honour the control-plane read gate: a denial
//! refuses the request with the observer's error, and a scope narrows what
//! comes back.
//!
//! The fixture is one collection, `items`, with six rows: three in category
//! `a`, two in `b`, one with none. The observer either scopes `items` to
//! `cat = 'a'` or denies it.

mod common;

use std::sync::atomic::{AtomicU8, Ordering};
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
use velesdb_core::observer::{AccessDecision, AccessScope, QueryAccessContext, QueryOperationKind};
use velesdb_core::velesql::Parser;
use velesdb_core::DatabaseObserver;

/// What the observer answers for `items`; until one is set it allows.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Rule {
    Deny = 1,
    ScopeToA = 2,
}

#[derive(Default)]
struct PolicyObserver {
    rule: AtomicU8,
}

impl PolicyObserver {
    fn set(&self, rule: Rule) {
        self.rule.store(rule as u8, Ordering::SeqCst);
    }
}

impl DatabaseObserver for PolicyObserver {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        if ctx.collection != "items" {
            return Ok(AccessDecision::Allow);
        }
        Ok(match self.rule.load(Ordering::SeqCst) {
            r if r == Rule::Deny as u8 => AccessDecision::Deny(velesdb_core::Error::Query(
                "read denied by governance policy".to_string(),
            )),
            r if r == Rule::ScopeToA as u8 => {
                #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
                let mut scope = AccessScope::default();
                scope.filter = Parser::parse("SELECT * FROM items WHERE cat = 'a'")
                    .expect("test: parse scope")
                    .select
                    .where_clause;
                AccessDecision::AllowWithScope(scope)
            }
            _ => AccessDecision::Allow,
        })
    }
}

/// Denies only `VectorSearch` reads on `items`; every other operation and
/// collection is allowed — including `Select` on `items` itself.
#[derive(Default)]
struct KindObserver;

impl DatabaseObserver for KindObserver {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        if ctx.collection == "items" && ctx.operation == QueryOperationKind::VectorSearch {
            return Ok(AccessDecision::Deny(velesdb_core::Error::Query(
                "vector reads denied by governance policy".to_string(),
            )));
        }
        Ok(AccessDecision::Allow)
    }
}

async fn send(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .expect("test: build request");
    let response = app.clone().oneshot(request).await.expect("test: request");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("test: read body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// An app over `items` (six rows) whose reads go through `observer`.
async fn setup() -> (TempDir, Router, Arc<PolicyObserver>) {
    let dir = TempDir::new().expect("test: dir");
    let observer = Arc::new(PolicyObserver::default());
    let db = velesdb_core::Database::open_with_observer(dir.path(), observer.clone())
        .expect("test: open db");
    let (app, _state) = create_full_app(db);
    let (status, _) = send(
        &app,
        "POST",
        "/collections",
        Some(json!({"name": "items", "dimension": 4, "metric": "cosine"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let points: Vec<Value> = [
        (1, Some("a")),
        (2, Some("a")),
        (3, Some("a")),
        (4, Some("b")),
        (5, Some("b")),
        (6, None),
    ]
    .iter()
    .map(|(id, cat)| {
        let payload = cat.map_or_else(|| json!({"amount": 1}), |c| json!({"cat": c, "amount": 1}));
        json!({"id": id, "vector": [1.0, 0.0, 0.0, 0.0], "payload": payload})
    })
    .collect();
    let (status, _) = send(
        &app,
        "POST",
        "/collections/items/points",
        Some(json!({ "points": points })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    (dir, app, observer)
}

fn query_body(sql: &str) -> Value {
    json!({"query": sql, "params": {}})
}

/// GIVEN `items` scoped to `cat = 'a'`
/// WHEN `COUNT(*)` is sent to `/aggregate` and to `/query`
/// THEN both count the 3 scoped rows, not the 6 stored.
#[tokio::test]
async fn aggregate_endpoints_count_only_the_scoped_rows() {
    let (_dir, app, observer) = setup().await;
    let (_, unscoped) = send(
        &app,
        "POST",
        "/aggregate",
        Some(query_body("SELECT COUNT(*) AS n FROM items")),
    )
    .await;
    assert_eq!(unscoped["result"]["n"], 6, "{unscoped}");

    observer.set(Rule::ScopeToA);

    for endpoint in ["/aggregate", "/query"] {
        let (status, body) = send(
            &app,
            "POST",
            endpoint,
            Some(query_body("SELECT COUNT(*) AS n FROM items")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{endpoint}: {body}");
        assert_eq!(body["result"]["n"], 3, "{endpoint}: {body}");
    }
}

/// GIVEN a MATCH statement
/// WHEN it is sent to `/aggregate` and to `/query`
/// THEN core's routing rule (`Query::is_aggregation`) reads it as no
///      aggregation on both: `/aggregate` refuses it, `/query` runs it as a
///      graph query and answers rows, not an aggregate `result`.
#[tokio::test]
async fn a_match_is_never_routed_as_an_aggregation() {
    let (_dir, app, _observer) = setup().await;
    let body =
        || json!({"query": "MATCH (a) RETURN a LIMIT 3", "params": {"_collection": "items"}});

    let (status, refused) = send(&app, "POST", "/aggregate", Some(body())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(
        refused.to_string().contains("Only aggregation queries"),
        "{refused}"
    );

    let (status, rows) = send(&app, "POST", "/query", Some(body())).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert!(rows.get("result").is_none(), "{rows}");
    assert!(rows["results"].is_array(), "{rows}");
}

/// GIVEN `items` scoped to `cat = 'a'`
/// WHEN a `GROUP BY cat` is sent to `/aggregate`
/// THEN only the `a` group comes back.
#[tokio::test]
async fn aggregate_group_by_returns_only_the_scoped_groups() {
    let (_dir, app, observer) = setup().await;
    observer.set(Rule::ScopeToA);

    let (status, body) = send(
        &app,
        "POST",
        "/aggregate",
        Some(query_body(
            "SELECT cat, COUNT(*) AS n FROM items GROUP BY cat",
        )),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let groups = body["result"].as_array().expect("test: groups array");
    assert_eq!(groups.len(), 1, "{body}");
    assert_eq!(groups[0]["cat"], "a", "{body}");
}

/// GIVEN the observer denies `items`
/// WHEN an aggregate is sent to `/aggregate` or `/query`
/// THEN the request is refused and carries the observer's message.
#[tokio::test]
async fn aggregate_endpoints_refuse_a_denied_read() {
    let (_dir, app, observer) = setup().await;
    observer.set(Rule::Deny);

    for endpoint in ["/aggregate", "/query"] {
        let (status, body) = send(
            &app,
            "POST",
            endpoint,
            Some(query_body("SELECT COUNT(*) AS n FROM items")),
        )
        .await;
        assert!(
            !status.is_success(),
            "{endpoint} must refuse, got {status}: {body}"
        );
        assert!(
            body.to_string()
                .contains("read denied by governance policy"),
            "{endpoint}: {body}"
        );
    }
}

/// GIVEN the observer denies `items`, then scopes it to `cat = 'a'`
/// WHEN a point is read by id
/// THEN the denial refuses it, and an out-of-scope point reads as not found
///      while an in-scope one is returned.
#[tokio::test]
async fn get_point_honours_the_read_gate() {
    let (_dir, app, observer) = setup().await;
    observer.set(Rule::Deny);
    let (status, body) = send(&app, "GET", "/collections/items/points/4", None).await;
    assert!(
        !status.is_success(),
        "denied get must refuse, got {status}: {body}"
    );

    observer.set(Rule::ScopeToA);
    let (status, _) = send(&app, "GET", "/collections/items/points/4", None).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an out-of-scope point is hidden"
    );
    let (status, body) = send(&app, "GET", "/collections/items/points/1", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// GIVEN the observer denies `items`, then scopes it to `cat = 'a'`
/// WHEN the collection is scrolled
/// THEN the denial refuses it, and the scope returns only the 3 `a` rows.
#[tokio::test]
async fn scroll_honours_the_read_gate() {
    let (_dir, app, observer) = setup().await;
    observer.set(Rule::Deny);
    let (status, body) = send(
        &app,
        "POST",
        "/collections/items/points/scroll",
        Some(json!({"batch_size": 100})),
    )
    .await;
    assert!(
        !status.is_success(),
        "denied scroll must refuse, got {status}: {body}"
    );

    observer.set(Rule::ScopeToA);
    let (status, body) = send(
        &app,
        "POST",
        "/collections/items/points/scroll",
        Some(json!({"batch_size": 100})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["points"].as_array().map(Vec::len), Some(3), "{body}");
}

/// GIVEN the observer denies `items`, then scopes it
/// WHEN a point's relations are listed (a graph read with no filter channel)
/// THEN the denial refuses it, and the scope refuses it rather than run
///      unscoped (`400` `VELES-009`), as the other graph reads do.
#[tokio::test]
async fn point_relations_honour_the_read_gate() {
    let (_dir, app, observer) = setup().await;
    let (status, _) = send(&app, "GET", "/collections/items/points/1/relations", None).await;
    assert_eq!(status, StatusCode::OK, "allowed relations read");

    observer.set(Rule::Deny);
    let (status, body) = send(&app, "GET", "/collections/items/points/1/relations", None).await;
    assert!(
        !status.is_success(),
        "denied relations must refuse, got {status}: {body}"
    );

    observer.set(Rule::ScopeToA);
    let (status, body) = send(&app, "GET", "/collections/items/points/1/relations", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "VELES-009", "{body}");
}

/// GIVEN the observer denies `items`, then scopes it
/// WHEN its metadata is read — `GET /collections/items`, `/empty`,
///      `/sanity`, `/config`, `/stats`, `/diagnostics` — each of which
///      carries the point count or statistics
/// THEN the denial refuses each, and a scope refuses each with `VELES-009`
///      rather than leak the unscoped count.
#[tokio::test]
async fn collection_metadata_endpoints_honour_the_read_gate() {
    let (_dir, app, observer) = setup().await;
    let uris = [
        "/collections/items",
        "/collections/items/empty",
        "/collections/items/sanity",
        "/collections/items/config",
        "/collections/items/diagnostics",
    ];
    for uri in uris {
        let (status, body) = send(&app, "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "allowed: {uri}: {body}");
    }

    observer.set(Rule::Deny);
    for uri in uris {
        let (status, body) = send(&app, "GET", uri, None).await;
        assert!(
            !status.is_success(),
            "denied metadata read must refuse: {uri} -> {status}: {body}"
        );
    }

    observer.set(Rule::ScopeToA);
    for uri in uris {
        let (status, body) = send(&app, "GET", uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["code"], "VELES-009", "{uri}: {body}");
    }
}

/// GIVEN the observer denies `items`, then scopes it
/// WHEN a plan-only `/query/explain` runs — it leaks calibrated statistics
/// THEN the denial refuses it, and the scope refuses it too rather than
///      leak the unscoped plan statistics.
#[tokio::test]
async fn plan_only_explain_honours_the_read_gate() {
    let (_dir, app, observer) = setup().await;
    let explain =
        || json!({"query": "SELECT * FROM items WHERE cat = 'a'", "analyze": false, "params": {}});
    let (status, _) = send(&app, "POST", "/query/explain", Some(explain())).await;
    assert_eq!(status, StatusCode::OK, "allowed EXPLAIN");

    observer.set(Rule::Deny);
    let (status, body) = send(&app, "POST", "/query/explain", Some(explain())).await;
    assert!(
        !status.is_success(),
        "denied EXPLAIN must refuse, got {status}: {body}"
    );

    observer.set(Rule::ScopeToA);
    let (status, _) = send(&app, "POST", "/query/explain", Some(explain())).await;
    // `/query/explain` answers a client's failure `422` by contract, so the
    // scope refusal carries that status rather than `400 VELES-009`.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// GIVEN the observer denies `items`
/// WHEN a plan-only `/query/explain` names `items` beside a collection that
///      does not exist
/// THEN the gate answers first: the caller is refused, not told `404` for
///      the other name.
#[tokio::test]
async fn plan_only_explain_asks_the_gate_before_it_names_a_missing_collection() {
    let (_dir, app, observer) = setup().await;
    let explain = json!({
        "query": "SELECT * FROM ghost UNION SELECT * FROM items",
        "analyze": false,
        "params": {}
    });

    observer.set(Rule::Deny);
    let (status, body) = send(&app, "POST", "/query/explain", Some(explain)).await;
    assert!(
        !status.is_success() && status != StatusCode::NOT_FOUND,
        "denied EXPLAIN must be refused before any name is resolved, got {status}: {body}"
    );
}

/// GIVEN an observer that denies `VectorSearch` reads of `items` but allows
///      `Select` on it — a refusal the endpoint's own `Select`-keyed check
///      cannot see, only the in-core gate can
/// WHEN a plan-only `/query/explain` of a NEAR query runs
/// THEN the denial surfaces as an error status — never a fallback plan
///      payload with HTTP 200 the caller cannot tell from a real one (#2587).
#[tokio::test]
async fn plan_only_explain_propagates_a_denial_the_select_check_missed() {
    let dir = TempDir::new().expect("test: dir");
    let db = velesdb_core::Database::open_with_observer(dir.path(), Arc::new(KindObserver))
        .expect("test: open db");
    let (app, _state) = create_full_app(db);
    let (status, _) = send(
        &app,
        "POST",
        "/collections",
        Some(json!({"name": "items", "dimension": 4, "metric": "cosine"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let explain = || json!({"query": "SELECT * FROM items WHERE vector NEAR $v LIMIT 3", "analyze": false, "params": {}});

    // A plain SELECT explain is allowed — the observer denies vector reads only.
    let (status, body) = send(
        &app,
        "POST",
        "/query/explain",
        Some(
            json!({"query": "SELECT * FROM items WHERE cat = 'a'", "analyze": false, "params": {}}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "allowed SELECT explain: {body}");

    let (status, body) = send(&app, "POST", "/query/explain", Some(explain())).await;
    assert!(
        !status.is_success(),
        "denied vector EXPLAIN must refuse, got {status}: {body}"
    );
    assert!(
        body.to_string().contains("vector reads denied"),
        "{status}: {body}"
    );
}

/// GIVEN the observer denies `items`
/// WHEN a plan-only `/query/explain` of a `MATCH` whose target arrives in the
///      `_collection` param runs
/// THEN the gate is consulted on the traversal target and the denial is an
///      error — never a `200` plan payload (#2598): the plan-only path used to
///      gate with empty params, so the `_collection` target was never asked
///      about.
#[tokio::test]
async fn plan_only_explain_gates_a_match_addressed_by_the_collection_param() {
    let (_dir, app, observer) = setup().await;
    let explain = || json!({"query": "MATCH (a)-[:KNOWS]->(b) RETURN a, b LIMIT 10", "analyze": false, "params": {"_collection": "items"}});

    let (status, body) = send(&app, "POST", "/query/explain", Some(explain())).await;
    assert_eq!(status, StatusCode::OK, "allowed MATCH explain: {body}");

    observer.set(Rule::Deny);
    let (status, body) = send(&app, "POST", "/query/explain", Some(explain())).await;
    assert!(
        !status.is_success(),
        "denied MATCH explain must refuse, got {status}: {body}"
    );
    assert!(
        body.to_string()
            .contains("read denied by governance policy"),
        "{status}: {body}"
    );
}

/// GIVEN `items` is a graph collection the observer then denies
/// WHEN the SSE traversal endpoint is hit
/// THEN the denial itself refuses it, instead of streaming an unscoped
///      traversal — previously this endpoint consulted no observer at all.
///      Allowed first, the same request streams: the gate is what refuses.
#[tokio::test]
async fn stream_traverse_honours_the_read_gate() {
    let dir = TempDir::new().expect("test: dir");
    let observer = Arc::new(PolicyObserver::default());
    let db = velesdb_core::Database::open_with_observer(dir.path(), observer.clone())
        .expect("test: open db");
    let (app, _state) = create_full_app(db);
    common::create_graph_collection(&app, "items").await;
    let uri = "/collections/items/graph/traverse/stream?start_node=1";

    let (status, body) = send(&app, "GET", uri, None).await;
    assert_eq!(status, StatusCode::OK, "allowed stream traversal: {body}");

    observer.set(Rule::Deny);
    let (status, body) = send(&app, "GET", uri, None).await;
    assert!(
        !status.is_success(),
        "denied stream traversal must refuse, got {status}: {body}"
    );
    assert!(
        body.to_string()
            .contains("read denied by governance policy"),
        "{status}: {body}"
    );
}

fn result_ids(body: &Value) -> Vec<u64> {
    body["results"]
        .as_array()
        .expect("test: results")
        .iter()
        .filter_map(|r| r["id"].as_str()?.parse().ok())
        .collect()
}

/// GIVEN `items` scoped to `cat = 'a'`, rows 1..=5 holding a sparse vector,
/// the `b` rows (4, 5) the heaviest
/// WHEN a sparse-only `/search` is sent, with and without a filter of its own
/// THEN only scoped rows come back, best first, the request's filter
/// narrowing them further — the scope AND-ed into core's filtered walk, as
/// the Python binding does, where the server refused the search.
#[tokio::test]
async fn a_sparse_only_search_returns_only_the_scoped_rows() {
    let (_dir, app, observer) = setup().await;
    let points: Vec<Value> = [
        (1, "a", 1.0),
        (2, "a", 2.0),
        (3, "a", 3.0),
        (4, "b", 9.0),
        (5, "b", 8.0),
    ]
    .iter()
    .map(|&(id, cat, weight)| {
        json!({"id": id, "vector": [1.0, 0.0, 0.0, 0.0],
                   "payload": {"cat": cat, "amount": 1, "rank": id},
                   "sparse_vectors": {"": {"indices": [3], "values": [weight]}}})
    })
    .collect();
    let (status, _) = send(
        &app,
        "POST",
        "/collections/items/points",
        Some(json!({ "points": points })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    observer.set(Rule::ScopeToA);

    let search = |filter: Option<Value>| {
        let mut body = json!({"sparse_vector": {"indices": [3], "values": [1.0]}, "top_k": 10});
        if let Some(filter) = filter {
            body["filter"] = filter;
        }
        send(&app, "POST", "/collections/items/search", Some(body))
    };
    let (status, body) = search(None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), [3, 2, 1], "{body}");

    let (status, body) = search(Some(
        json!({"condition": {"type": "eq", "field": "rank", "value": 2}}),
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), [2], "{body}");
}
