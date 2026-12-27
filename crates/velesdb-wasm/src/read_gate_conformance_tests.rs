//! The WASM executor's read gate decides exactly what core's decides.
//!
//! Both engines open the same collections and run every statement of
//! `conformance/read_gate_corpus.json` behind an observer that records each
//! collection it is asked about. Core's side is a real `Database` (host test
//! builds turn its `persistence` feature on, see `Cargo.toml`), so the WASM
//! set is compared with what core's own gate is asked, statement by
//! statement — not with a list written down here.
//!
//! The gate is asked before any collection is looked up: with an observer
//! that denies every read, a statement over collections that do not exist
//! answers the denial (`VELES-037`), never `CollectionNotFound`.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, Database, DatabaseObserver, DistanceMetric, GraphEdge, Point,
    QueryAccessContext,
};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::observer::{WasmAccessDecision, WasmObserver, WasmQueryAccessContext};
use crate::velesql_exec::execute;

/// The shared corpus: its statements and the params each runs with.
fn corpus() -> (Vec<String>, serde_json::Value) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/read_gate_corpus.json");
    let text = std::fs::read_to_string(path).expect("test: read the corpus");
    let corpus: serde_json::Value = serde_json::from_str(&text).expect("test: corpus JSON");
    let statements =
        serde_json::from_value(corpus["statements"].clone()).expect("test: statements");
    (statements, corpus["params"].clone())
}

const NAMES: [&str; 3] = ["docs", "other", "third"];

/// Every collection core's gate was asked about.
#[derive(Default)]
struct CoreRecorder {
    seen: Mutex<Vec<String>>,
}

impl DatabaseObserver for CoreRecorder {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        self.seen
            .lock()
            .expect("test: recorder lock")
            .push(ctx.collection.to_string());
        Ok(AccessDecision::Allow)
    }
}

/// Every collection the WASM gate was asked about; denies every read when
/// `deny` is set.
#[derive(Default)]
struct WasmRecorder {
    seen: RefCell<Vec<String>>,
    deny: bool,
}

impl WasmObserver for WasmRecorder {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        self.seen.borrow_mut().push(ctx.collection.to_string());
        if self.deny {
            WasmAccessDecision::Deny(format!("denied '{}'", ctx.collection))
        } else {
            WasmAccessDecision::Allow
        }
    }
}

fn point_vector(id: u8) -> Vec<f32> {
    vec![1.0, f32::from(id) * 0.1, 0.0, 0.0]
}

/// Core's side: `docs`, `other`, `third`, points 1..6, an edge 1 -> 2.
fn core_fixture() -> (tempfile::TempDir, Database, Arc<CoreRecorder>) {
    let recorder = Arc::new(CoreRecorder::default());
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), recorder.clone()).expect("test: open");
    for name in NAMES {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert((1..=6_u8).map(|id| {
                let cat = if id.is_multiple_of(2) { "a" } else { "b" };
                let payload = serde_json::json!({"cat": cat, "x": id});
                Point::new(u64::from(id), point_vector(id), Some(payload))
            }))
            .expect("test: upsert");
        collection
            .add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
            .expect("test: add edge");
    }
    recorder.seen.lock().expect("test: recorder lock").clear();
    (dir, db, recorder)
}

/// The WASM side: the same collections, points and edges.
fn wasm_fixture(recorder: Rc<WasmRecorder>) -> DatabaseInner {
    let mut db = DatabaseInner::new();
    for name in NAMES {
        db.create_collection(name, 4, "cosine")
            .expect("test: create");
        for id in 1..=6_u8 {
            let cat = if id.is_multiple_of(2) { "a" } else { "b" };
            let params = serde_json::json!({ "v": point_vector(id) }).to_string();
            let sql =
                format!("INSERT INTO {name} (id, vector, cat, x) VALUES ({id}, $v, '{cat}', {id})");
            execute(&mut db, &sql, Some(&params)).expect("test: insert");
        }
        let edge = format!("INSERT EDGE INTO {name} (source = 1, target = 2, label = 'REL')");
        execute(&mut db, &edge, None).expect("test: edge");
    }
    db.register_observer(recorder);
    db
}

fn recorded(seen: Vec<String>) -> BTreeSet<String> {
    seen.into_iter().collect()
}

/// For every statement of the corpus, the WASM gate is asked about exactly
/// the collections core's gate is asked about.
#[test]
fn the_wasm_gate_decides_what_cores_gate_decides() {
    let (statements, params) = corpus();
    let core_params: HashMap<String, serde_json::Value> =
        serde_json::from_value(params.clone()).expect("test: params");
    let wasm_params = params.to_string();
    let (_dir, core, core_seen) = core_fixture();
    let wasm_seen = Rc::new(WasmRecorder::default());
    let mut wasm = wasm_fixture(wasm_seen.clone());
    let mut mismatches = Vec::new();
    for sql in &statements {
        let query = Parser::parse(sql).expect("test: parse");
        let core_outcome = core.execute_statement(&query, &core_params);
        assert!(core_outcome.is_ok(), "core {sql}: {:?}", core_outcome.err());
        let core_set = recorded(std::mem::take(
            &mut *core_seen.seen.lock().expect("test: recorder lock"),
        ));
        // The WASM executor may refuse a shape it does not run (a scalar
        // subquery): it is asked about the same reads first all the same.
        let _ = execute(&mut wasm, sql, Some(&wasm_params));
        let wasm_set = recorded(std::mem::take(&mut *wasm_seen.seen.borrow_mut()));
        if wasm_set != core_set {
            mismatches.push(format!("{sql}: core {core_set:?}, wasm {wasm_set:?}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// With an observer that denies every read, no statement looks a
/// collection up: over a database holding none, each answers the denial
/// (`VELES-037`), never `VELES-002`. `SHOW COLLECTIONS` and an `INSERT` read
/// none.
#[test]
fn a_denied_statement_looks_no_collection_up() {
    let (statements, params) = corpus();
    let params = params.to_string();
    let mut db = DatabaseInner::new();
    db.register_observer(Rc::new(WasmRecorder {
        deny: true,
        ..WasmRecorder::default()
    }));
    let mut leaks = Vec::new();
    let reads = |sql: &&String| !sql.starts_with("SHOW ") && !sql.starts_with("INSERT ");
    for sql in statements.iter().filter(reads) {
        match execute(&mut db, sql, Some(&params)) {
            Err(ExecError::Core(velesdb_core::Error::AccessDenied(_))) => {}
            other => leaks.push(format!("{sql}: {:?}", other.map(|r| r.row_count()))),
        }
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}
