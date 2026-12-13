//! Tests for the wasm-local read-path observer gate (audit F-5.4, #1392).
//!
//! Run on the native host target (like the other `velesdb-wasm` tests). They
//! deliberately avoid the `JsValue`-returning `search`/`executeQuery` FFI
//! methods (which panic off `wasm32`) and exercise the gate through the
//! `String`-error seams: [`DatabaseInner::check_query_access`],
//! [`crate::velesql_exec::execute`], and the shared [`gate`] helper the
//! `WasmCollectionHandle::search` path uses.

use std::rc::Rc;

use super::{
    gate, WasmAccessDecision, WasmObserver, WasmQueryAccessContext, WasmQueryOperationKind,
};
use crate::database::{DatabaseInner, WasmDatabase};

/// Observer that denies a configured set of operations.
struct DenyObserver {
    deny: Vec<WasmQueryOperationKind>,
}

impl DenyObserver {
    fn new(deny: Vec<WasmQueryOperationKind>) -> Rc<Self> {
        Rc::new(Self { deny })
    }
}

impl WasmObserver for DenyObserver {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        if self.deny.contains(&ctx.operation) {
            WasmAccessDecision::Deny(format!(
                "denied {:?} on '{}'",
                ctx.operation, ctx.collection
            ))
        } else {
            WasmAccessDecision::Allow
        }
    }
}

/// Observer using every default method — behaves as if absent (allow-all).
struct DefaultObserver;
impl WasmObserver for DefaultObserver {}

fn seeded_metadata_db() -> DatabaseInner {
    let mut inner = DatabaseInner::new();
    inner
        .create_metadata_collection("docs")
        .expect("test: create metadata collection");
    crate::velesql_exec::execute(
        &mut inner,
        "INSERT INTO docs (id, n) VALUES (1, 10), (2, 20), (3, 30)",
        None,
    )
    .expect("test: seed rows");
    inner
}

// --- gate helper: zero-overhead / allow-by-default ------------------------

#[test]
fn gate_without_observer_is_ok_for_every_op() {
    for op in [
        WasmQueryOperationKind::VectorSearch,
        WasmQueryOperationKind::Select,
        WasmQueryOperationKind::GraphTraversal,
    ] {
        assert!(gate(None, "docs", op).is_ok());
    }
}

#[test]
fn gate_with_default_observer_allows() {
    let obs: Rc<dyn WasmObserver> = Rc::new(DefaultObserver);
    assert!(gate(Some(&obs), "docs", WasmQueryOperationKind::VectorSearch).is_ok());
}

#[test]
fn gate_deny_propagates_message() {
    let obs: Rc<dyn WasmObserver> = DenyObserver::new(vec![WasmQueryOperationKind::VectorSearch]);
    let err = gate(Some(&obs), "docs", WasmQueryOperationKind::VectorSearch)
        .expect_err("test: should be denied");
    assert_eq!(err.code(), "VELES-037", "core's access-denied error: {err}");
    assert!(err.to_string().contains("denied"));
    assert!(err.to_string().contains("docs"));
}

// --- DatabaseInner::check_query_access ------------------------------------

#[test]
fn check_query_access_no_observer_allows_all() {
    let inner = DatabaseInner::new();
    assert!(inner
        .check_query_access("docs", WasmQueryOperationKind::Select)
        .is_ok());
    assert!(inner
        .check_query_access("docs", WasmQueryOperationKind::VectorSearch)
        .is_ok());
}

#[test]
fn check_query_access_denies_only_targeted_op() {
    let mut inner = DatabaseInner::new();
    inner.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::VectorSearch,
    ]));
    assert!(
        inner
            .check_query_access("docs", WasmQueryOperationKind::VectorSearch)
            .is_err(),
        "targeted op is denied"
    );
    assert!(
        inner
            .check_query_access("docs", WasmQueryOperationKind::Select)
            .is_ok(),
        "non-targeted op is allowed"
    );
}

// --- VelesQL SELECT read path ---------------------------------------------

/// A plan carries the collection's row count: `EXPLAIN` passes the gate of
/// the read it explains, and a refused caller is not told whether the
/// collection exists either.
#[test]
fn explain_of_a_denied_select_is_denied() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    for statement in [
        "EXPLAIN SELECT * FROM docs",
        "EXPLAIN SELECT * FROM ghost",
        "EXPLAIN SELECT * FROM ghost UNION SELECT * FROM docs",
    ] {
        let err = crate::velesql_exec::execute(&mut inner, statement, None)
            .expect_err(statement)
            .to_string();
        assert!(err.contains("denied"), "{statement}: {err}");
    }
}

#[test]
fn select_denied_returns_error_and_no_rows() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    let err = crate::velesql_exec::execute(&mut inner, "SELECT * FROM docs", None)
        .expect_err("test: select must be denied");
    assert!(
        err.to_string().contains("denied"),
        "carries the denial message: {err}"
    );
}

#[test]
fn select_allowed_returns_rows() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(Rc::new(DefaultObserver));
    let r = crate::velesql_exec::execute(&mut inner, "SELECT * FROM docs", None)
        .expect("test: select allowed");
    assert_eq!(r.row_count(), 3);
}

#[test]
fn select_without_observer_is_unchanged() {
    // Zero-overhead path: identical behavior to pre-observer code.
    let mut inner = seeded_metadata_db();
    let r =
        crate::velesql_exec::execute(&mut inner, "SELECT * FROM docs", None).expect("test: select");
    assert_eq!(r.row_count(), 3);
}

#[test]
fn set_operation_operands_are_each_gated() {
    // A set operation asks the gate about its operands itself
    // (`velesql_setops::check_read_access`); a Select-deny must block the
    // compound too.
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    let err = crate::velesql_exec::execute(
        &mut inner,
        "SELECT * FROM docs UNION SELECT * FROM docs",
        None,
    )
    .expect_err("test: union must be denied");
    assert!(err.to_string().contains("denied"));
}

/// The gate answers before any store is resolved: a refused caller is not
/// told which operand names a collection that exists.
#[test]
fn a_denied_set_operation_does_not_say_which_operand_exists() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    for statement in [
        "SELECT * FROM ghost UNION SELECT * FROM docs",
        "SELECT * FROM docs UNION SELECT * FROM ghost",
    ] {
        let err = crate::velesql_exec::execute(&mut inner, statement, None)
            .expect_err(statement)
            .to_string();
        assert!(err.contains("denied"), "{statement}: {err}");
    }
}

/// `ANALYZE` answers the collection's row count: a read the gate decides as
/// it does `DESCRIBE`, before the collection is looked up.
#[test]
fn analyze_is_denied_before_the_collection_is_looked_up() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    for statement in ["ANALYZE docs", "ANALYZE ghost"] {
        let err = crate::velesql_exec::execute(&mut inner, statement, None)
            .expect_err(statement)
            .to_string();
        assert!(err.contains("denied"), "{statement}: {err}");
    }
}

// --- Graph read paths ------------------------------------------------------

#[test]
fn select_edges_denied_before_store_lookup() {
    // Deny short-circuits ahead of the graph-store lookup: the error is the
    // denial, not "Graph not found".
    let mut inner = DatabaseInner::new();
    inner.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::GraphTraversal,
    ]));
    let err = crate::velesql_exec::execute(&mut inner, "SELECT EDGES FROM social", None)
        .expect_err("test: select edges denied");
    assert!(
        err.to_string().contains("denied"),
        "denial wins over not-found: {err}"
    );
}

/// The graph API's edge reads ask the gate before they look the collection
/// up, as `SELECT EDGES` does: a refused caller gets the denial whether or
/// not the collection exists.
#[test]
fn the_graph_api_edge_reads_are_denied_before_the_collection_is_looked_up() {
    let mut inner = seeded_metadata_db();
    inner.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::GraphTraversal,
    ]));
    for collection in ["docs", "ghost"] {
        let listed = inner.edges(collection, None).map(|edges| edges.len());
        let counted = inner.edge_count(collection);
        for (read, outcome) in [("edges", listed), ("edge_count", counted)] {
            let err = outcome.expect_err(read).to_string();
            assert!(err.contains("denied"), "{read}({collection}): {err}");
        }
    }
}

#[test]
fn select_edges_allowed_passes_gate_to_store_lookup() {
    // With an allowing observer the gate is transparent: execution proceeds
    // to the store lookup, which reports the missing graph (proving the gate
    // did not short-circuit).
    let mut inner = DatabaseInner::new();
    inner.register_observer(Rc::new(DefaultObserver));
    let err = crate::velesql_exec::execute(&mut inner, "SELECT EDGES FROM social", None)
        .expect_err("test: missing graph");
    assert!(
        err.to_string().contains("not found"),
        "gate is transparent: {err}"
    );
}

// --- WasmCollectionHandle observer snapshot -------------------------------

#[test]
fn handle_snapshots_observer_registered_before_handout() {
    let mut db = WasmDatabase::new();
    db.create_collection("docs", 4, "cosine")
        .expect("test: create");
    db.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::VectorSearch,
    ]));
    let handle = db.get_collection("docs").expect("test: handle");
    assert!(
        handle.has_observer(),
        "handle obtained after registration is governed"
    );
}

#[test]
fn handle_obtained_before_registration_has_no_observer() {
    let mut db = WasmDatabase::new();
    db.create_collection("docs", 4, "cosine")
        .expect("test: create");
    let handle = db.get_collection("docs").expect("test: handle");
    db.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::VectorSearch,
    ]));
    assert!(
        !handle.has_observer(),
        "handle snapshots observer state at hand-out time"
    );
}

// --- register replaces -----------------------------------------------------

#[test]
fn register_observer_replaces_previous() {
    let mut inner = DatabaseInner::new();
    inner.register_observer(Rc::new(DefaultObserver));
    assert!(inner
        .check_query_access("docs", WasmQueryOperationKind::Select)
        .is_ok());
    inner.register_observer(DenyObserver::new(vec![WasmQueryOperationKind::Select]));
    assert!(inner
        .check_query_access("docs", WasmQueryOperationKind::Select)
        .is_err());
}

// --- JOIN secondary collections --------------------------------------------

/// Observer that denies every read of one named collection.
struct DenyCollection(&'static str);

impl WasmObserver for DenyCollection {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        if ctx.collection == self.0 {
            WasmAccessDecision::Deny(format!("denied reads of '{}'", self.0))
        } else {
            WasmAccessDecision::Allow
        }
    }
}

#[test]
fn join_secondary_collection_is_gated() {
    // GIVEN `docs` (allowed) and `secret` (denied), joinable on id
    let mut inner = seeded_metadata_db();
    inner
        .create_metadata_collection("secret")
        .expect("test: create secret");
    crate::velesql_exec::execute(
        &mut inner,
        "INSERT INTO secret (id, pin) VALUES (1, 1234)",
        None,
    )
    .expect("test: seed secret");
    let join = "SELECT * FROM docs JOIN secret ON docs.id = secret.id";
    let allowed = crate::velesql_exec::execute(&mut inner, join, None).expect("test: join runs");
    assert_eq!(allowed.row_count(), 1, "the join reads secret's row");

    // WHEN the observer denies `secret` THEN the JOIN that merges it is refused
    inner.register_observer(Rc::new(DenyCollection("secret")));
    let err = crate::velesql_exec::execute(&mut inner, join, None)
        .expect_err("test: a JOIN on a denied collection must be refused");
    assert!(
        err.to_string().contains("secret"),
        "carries the denial: {err}"
    );
}

/// Every operand of a set operation is asked about, not the first alone —
/// and before any store is resolved, so the denial of a later operand
/// answers ahead of an earlier operand's missing collection. `EXPLAIN`
/// passes the same gate.
#[test]
fn a_set_operation_is_refused_for_any_denied_operand() {
    let mut inner = seeded_metadata_db();
    inner
        .create_metadata_collection("secret")
        .expect("test: create secret");
    inner.register_observer(Rc::new(DenyCollection("secret")));
    for statement in [
        "SELECT * FROM docs UNION SELECT * FROM secret",
        "SELECT * FROM ghost UNION SELECT * FROM secret",
        "SELECT * FROM docs UNION SELECT * FROM docs UNION SELECT * FROM secret",
        "EXPLAIN SELECT * FROM ghost UNION SELECT * FROM secret",
    ] {
        let err = crate::velesql_exec::execute(&mut inner, statement, None)
            .expect_err(statement)
            .to_string();
        assert!(
            err.contains("denied reads of 'secret'"),
            "{statement}: {err}"
        );
    }
}

// --- MATCH gate names the collection the MATCH reads ---------------------

/// Observer that records the collection of every governed read.
struct RecordingObserver {
    seen: std::cell::RefCell<Vec<String>>,
}

impl WasmObserver for RecordingObserver {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        self.seen.borrow_mut().push(ctx.collection.to_string());
        WasmAccessDecision::Allow
    }
}

/// GIVEN a MATCH that targets `kg` through the `_collection` param
/// WHEN it runs under an observer
/// THEN the gate is asked about `kg` — the graph the MATCH reads — not `""`,
///      which a per-collection policy would not recognise.
#[test]
fn match_gate_names_the_collection_param_target() {
    let mut inner = DatabaseInner::new();
    crate::velesql_exec::execute(
        &mut inner,
        "INSERT EDGE INTO kg (source = 1, target = 2, label = 'R')",
        None,
    )
    .expect("test: seed kg");
    let observer = Rc::new(RecordingObserver {
        seen: std::cell::RefCell::new(Vec::new()),
    });
    inner.register_observer(observer.clone());

    let _ = crate::velesql_exec::execute(
        &mut inner,
        "MATCH (a)-[:R]->(b) RETURN a, b",
        Some(r#"{"_collection": "kg"}"#),
    );
    assert_eq!(*observer.seen.borrow(), ["kg"]);
}

/// GIVEN a MATCH naming no collection
/// THEN the gate is asked about `graph`, the store it reads.
#[test]
fn match_gate_names_the_default_graph() {
    let mut inner = DatabaseInner::new();
    let observer = Rc::new(RecordingObserver {
        seen: std::cell::RefCell::new(Vec::new()),
    });
    inner.register_observer(observer.clone());

    let _ = crate::velesql_exec::execute(&mut inner, "MATCH (a)-[:R]->(b) RETURN a, b", None);
    assert_eq!(*observer.seen.borrow(), ["graph"]);
}

/// GIVEN a MATCH whose second node is annotated `@docs` (its payload is
///       merged from that collection)
/// WHEN it runs under an observer
/// THEN the gate is asked about both collections it reads: the graph and
///      `docs`. Asking only about the graph would let `docs` payloads through
///      a policy that denies `docs`.
#[test]
fn match_gate_names_every_collection_the_match_reads() {
    let mut inner = seeded_metadata_db();
    crate::velesql_exec::execute(
        &mut inner,
        "INSERT EDGE INTO graph (source = 1, target = 2, label = 'R')",
        None,
    )
    .expect("test: seed graph");
    let observer = Rc::new(RecordingObserver {
        seen: std::cell::RefCell::new(Vec::new()),
    });
    inner.register_observer(observer.clone());

    let _ = crate::velesql_exec::execute(&mut inner, "MATCH (a)-[:R]->(b@docs) RETURN a, b", None);
    assert_eq!(*observer.seen.borrow(), ["graph", "docs"]);
}

/// A VelesQL `NEAR` is a vector search: a policy that refuses vector search
/// refuses it through `executeQuery` too, where it used to be asked as a
/// plain `Select` and pass.
#[test]
fn a_velesql_near_is_gated_as_a_vector_search() {
    let mut inner = DatabaseInner::new();
    inner
        .create_collection("vecs", 2, "cosine")
        .expect("test: create");
    crate::velesql_exec::execute(
        &mut inner,
        "INSERT INTO vecs (id, vector) VALUES (1, $v)",
        Some(r#"{"v": [1.0, 0.0]}"#),
    )
    .expect("test: insert");
    inner.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::VectorSearch,
    ]));
    let err = crate::velesql_exec::execute(
        &mut inner,
        "SELECT * FROM vecs WHERE vector NEAR $v LIMIT 1",
        Some(r#"{"v": [1.0, 0.0]}"#),
    )
    .expect_err("test: a NEAR query is a vector search");
    assert!(err.to_string().contains("denied"), "{err}");
    crate::velesql_exec::execute(&mut inner, "SELECT * FROM vecs", None)
        .expect("test: a plain SELECT is still a Select");
}

/// A `NEAR` operand of a set operation is asked as the vector search it is,
/// whichever operand it is, and so is the read an `EXPLAIN` plans: a caller
/// refused vector search gets neither the rows nor the plan.
#[test]
fn a_near_operand_of_a_set_operation_is_gated_as_a_vector_search() {
    let mut inner = DatabaseInner::new();
    inner
        .create_collection("vecs", 2, "cosine")
        .expect("test: create");
    inner.register_observer(DenyObserver::new(vec![
        WasmQueryOperationKind::VectorSearch,
    ]));
    let params = Some(r#"{"v": [1.0, 0.0]}"#);
    for allowed in [
        "SELECT * FROM vecs UNION SELECT * FROM vecs",
        "EXPLAIN SELECT * FROM vecs UNION SELECT * FROM vecs",
    ] {
        crate::velesql_exec::execute(&mut inner, allowed, params)
            .unwrap_or_else(|err| panic!("{allowed}: plain operands are Selects: {err}"));
    }
    for statement in [
        "SELECT * FROM vecs UNION SELECT * FROM vecs WHERE vector NEAR $v LIMIT 1",
        "SELECT * FROM vecs WHERE vector NEAR $v UNION SELECT * FROM vecs",
        "EXPLAIN SELECT * FROM vecs WHERE vector NEAR $v LIMIT 1",
        "EXPLAIN SELECT * FROM vecs UNION SELECT * FROM vecs WHERE vector NEAR $v LIMIT 1",
    ] {
        let err = crate::velesql_exec::execute(&mut inner, statement, params)
            .expect_err(statement)
            .to_string();
        assert!(err.contains("denied"), "{statement}: {err}");
    }
}
