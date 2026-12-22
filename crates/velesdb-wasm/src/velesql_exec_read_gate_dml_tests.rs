//! What the WASM executor answers where core's contract decides it
//! (`docs/guides/WASM_VELESQL.md`):
//!
//! - a write that selects what it writes reads its target: under an observer
//!   that denies reads, `UPDATE`, `DELETE` and `DELETE EDGE` are refused
//!   before anything is written; an `INSERT` runs and returns its count;
//! - `TRUNCATE` runs, and answers how many rows it removed only to a caller
//!   who may read them;
//! - `INSERT EDGE` refuses an endpoint that is no node (`VELES-022`);
//! - `SHOW COLLECTIONS` answers core's row;
//! - `EXPLAIN` is admitted as its read is: it plans nothing the executor
//!   refuses to run, and refuses it with the same error.

use std::rc::Rc;

use crate::database::DatabaseInner;
use crate::observer::{WasmAccessDecision, WasmObserver, WasmQueryAccessContext};
use crate::velesql_exec::execute;

/// Denies every read; a write asks no read hook.
struct DenyReads;

impl WasmObserver for DenyReads {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        WasmAccessDecision::Deny(format!("reads of '{}' denied", ctx.collection))
    }
}

/// `docs`: rows 1..3, `n = 10 × id`; reads denied when `denied`.
fn seeded(denied: bool) -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: docs");
    let seed = "INSERT INTO docs (id, n) VALUES (1, 10), (2, 20), (3, 30)";
    execute(&mut db, seed, None).expect("test: seed");
    if denied {
        db.register_observer(Rc::new(DenyReads));
    }
    db
}

fn stored(db: &DatabaseInner) -> usize {
    db.get_shared_store("docs")
        .expect("test: store")
        .borrow()
        .ids
        .len()
}

/// Whatever the write would have found: the refusal says nothing of it.
#[test]
fn under_denial_a_write_that_selects_is_refused_before_it_writes() {
    let mut db = seeded(false);
    let edge = "INSERT EDGE INTO docs (id = 7, source = 1, target = 2, label = 'REL')";
    execute(&mut db, edge, None).expect("test: edge");
    db.register_observer(Rc::new(DenyReads));
    for write in [
        "UPDATE docs SET n = 0 WHERE n > 10",
        "UPDATE docs SET n = 0 WHERE n > 1000",
        "UPDATE docs SET n = 0",
        "DELETE FROM docs WHERE n > 10",
        "DELETE FROM docs WHERE id = 1",
        "DELETE FROM docs WHERE id = 1000",
        "DELETE EDGE 7 FROM docs",
        "DELETE EDGE 1000 FROM docs",
    ] {
        let refused = execute(&mut db, write, None).expect_err(write);
        assert_eq!(refused.code(), Some("VELES-037"), "{write}");
    }
    let store = db.get_shared_store("docs").expect("test: store");
    let kept: Vec<_> = store.borrow().payloads.iter().flatten().cloned().collect();
    let tens = [10, 20, 30].map(|n| serde_json::json!({ "n": n }));
    assert_eq!(kept, tens, "nothing was written");
    let edges = db.get_graph_store("docs").expect("test: graph");
    assert!(edges.borrow_mut().delete_edge_by_id(7), "the edge stands");
}

#[test]
fn under_denial_an_insert_runs_and_returns_the_count_it_states() {
    let mut db = seeded(true);
    let insert = execute(&mut db, "INSERT INTO docs (id, n) VALUES (9, 90)", None);
    assert_eq!(insert.expect("test: insert").row_count(), 1);
    assert_eq!(stored(&db), 4);
}

#[test]
fn an_allowed_delete_returns_its_count() {
    let mut db = seeded(false);
    let deleted = execute(&mut db, "DELETE FROM docs WHERE n > 10", None).expect("test: delete");
    assert_eq!(deleted.row_count(), 2);
}

#[test]
fn a_truncate_answers_cores_row_and_withholds_it_under_denial() {
    let mut db = seeded(false);
    let counted = execute(&mut db, "TRUNCATE docs", None).expect("test: truncate");
    assert_eq!(counted.rows_json(), r#"[{"deleted_count":3}]"#);

    let mut denied = seeded(true);
    let withheld = execute(&mut denied, "TRUNCATE docs", None).expect("test: truncate");
    assert_eq!(withheld.rows_json(), "[]");
    assert_eq!(stored(&denied), 0, "the truncate ran");
}

#[test]
fn insert_edge_refuses_an_endpoint_that_is_no_node() {
    let mut db = seeded(false);
    for missing in [
        "INSERT EDGE INTO docs (source = 1, target = 999, label = 'REL')",
        "INSERT EDGE INTO docs (source = 999, target = 1, label = 'REL')",
    ] {
        let refused = execute(&mut db, missing, None).expect_err(missing);
        assert_eq!(refused.code(), Some("VELES-022"), "{missing}");
    }
    let edge = "INSERT EDGE INTO docs (source = 1, target = 2, label = 'REL')";
    execute(&mut db, edge, None).expect("test: both endpoints are nodes");
}

/// Core's rows, in core's order: by name, whatever the creation order.
#[test]
fn show_collections_answers_cores_rows() {
    let mut db = DatabaseInner::new();
    let mut names = [
        "kiwi", "apple", "plum", "fig", "lime", "pear", "date", "nut",
    ];
    for name in names {
        db.create_collection(name, 4, "cosine")
            .expect("test: create");
    }
    db.create_metadata_collection("meta").expect("test: meta");
    let shown = execute(&mut db, "SHOW COLLECTIONS", None).expect("test: show");
    let rows: Vec<(u64, serde_json::Value)> = shown
        .rows_ref()
        .iter()
        .map(|row| {
            let data = serde_json::from_str(row.data_json_ref()).expect("test: row");
            (row.id(), data)
        })
        .collect();
    let held = names
        .iter()
        .map(|name| ((*name).to_string(), "vector"))
        .chain([("meta".to_string(), "metadata")]);
    assert_eq!(rows, velesdb_core::velesql::show_collections_rows(held));
    names.sort_unstable();
    assert_eq!(
        rows[0],
        (0, serde_json::json!({"name": names[0], "type": "vector"}))
    );
}

#[test]
fn explain_plans_nothing_the_executor_refuses() {
    let mut db = seeded(false);
    for read in [
        "SELECT * FROM docs WHERE n = (SELECT MAX(n) FROM docs)",
        "SELECT * FROM docs WHERE n = (SELECT MAX(n) FROM nowhere)",
        "SELECT * FROM docs JOIN nowhere ON docs.id = nowhere.id",
        "SELECT * FROM docs UNION SELECT * FROM nowhere",
        "SELECT n, COUNT(*) FROM docs GROUP BY n HAVING COUNT(*) > (SELECT MIN(n) FROM docs)",
    ] {
        let run = execute(&mut db, read, None).expect_err(read);
        let explain = format!("EXPLAIN {read}");
        let plan = execute(&mut db, &explain, None).expect_err(&explain);
        assert_eq!(plan.code(), run.code(), "{read}");
        assert_eq!(plan.to_string(), run.to_string(), "{read}");
    }
}
