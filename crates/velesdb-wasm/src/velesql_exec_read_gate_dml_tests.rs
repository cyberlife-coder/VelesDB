//! What the WASM executor answers where core's contract decides it
//! (`docs/guides/WASM_VELESQL.md`):
//!
//! - a write's result is a read of what it wrote: under an observer that
//!   denies reads, `UPDATE` and `INSERT` run and return their count, and a
//!   `DELETE` runs and withholds its count, as core's returns no row;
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

#[test]
fn under_denial_an_update_and_an_insert_run_and_return_their_count() {
    let mut db = seeded(true);
    assert!(execute(&mut db, "SELECT * FROM docs", None).is_err());
    let update =
        execute(&mut db, "UPDATE docs SET n = 0 WHERE n > 10", None).expect("test: update");
    assert_eq!(update.row_count(), 2);
    assert!(update.rows_ref().is_empty(), "no row it wrote");
    let insert =
        execute(&mut db, "INSERT INTO docs (id, n) VALUES (9, 90)", None).expect("test: insert");
    assert_eq!(insert.row_count(), 1);
    assert_eq!(stored(&db), 4);
}

#[test]
fn under_denial_a_delete_runs_and_withholds_its_count() {
    let mut db = seeded(true);
    let deleted = execute(&mut db, "DELETE FROM docs WHERE n > 10", None).expect("test: delete");
    assert_eq!(deleted.row_count(), 0, "core's DELETE returns no row");
    assert!(
        deleted.message().contains("withheld"),
        "{}",
        deleted.message()
    );
    assert_eq!(stored(&db), 1, "the delete ran");

    let mut allowed = seeded(false);
    let counted =
        execute(&mut allowed, "DELETE FROM docs WHERE n > 10", None).expect("test: delete");
    assert_eq!(counted.row_count(), 2);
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

#[test]
fn show_collections_answers_cores_row() {
    let mut db = DatabaseInner::new();
    db.create_collection("vecs", 4, "cosine")
        .expect("test: vecs");
    let shown = execute(&mut db, "SHOW COLLECTIONS", None).expect("test: show");
    let row: serde_json::Value =
        serde_json::from_str(shown.rows_ref()[0].data_json_ref()).expect("test: row");
    assert_eq!(
        row,
        velesdb_core::velesql::show_collections_row("vecs", "vector")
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
