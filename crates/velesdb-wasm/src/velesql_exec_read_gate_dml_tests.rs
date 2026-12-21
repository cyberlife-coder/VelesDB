//! What the WASM executor answers where core's contract decides it
//! (`docs/guides/WASM_VELESQL.md`):
//!
//! - `EXPLAIN` is admitted as its read is: it plans nothing the executor
//!   refuses to run, and refuses it with the same error.

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

/// `docs`: rows 1..3, `n = 10 × id`.
fn seeded() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("docs").expect("test: docs");
    let seed = "INSERT INTO docs (id, n) VALUES (1, 10), (2, 20), (3, 30)";
    execute(&mut db, seed, None).expect("test: seed");
    db
}

#[test]
fn explain_plans_nothing_the_executor_refuses() {
    let mut db = seeded();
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
