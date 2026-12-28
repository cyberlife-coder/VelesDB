//! The browser executor and the SELECT ceiling.

use crate::velesql_exec::execute;
use crate::velesql_exec_tests::{db_with_metadata, seed_metadata_docs};

/// A `LIMIT` above `MAX_SELECT_LIMIT` is refused (`V024`), not capped to
/// it; a `LIMIT` at the ceiling runs.
#[test]
fn a_limit_above_the_select_ceiling_is_refused() {
    let mut db = db_with_metadata();
    seed_metadata_docs(&mut db);
    let max = velesdb_core::velesql::MAX_SELECT_LIMIT;
    let sql = format!("SELECT * FROM docs LIMIT {}", max + 1);
    let err = execute(&mut db, &sql, None).expect_err("test: refused");
    assert!(err.to_string().contains("V024"), "{err}");
    let sql = format!("SELECT * FROM docs LIMIT {max}");
    let at_ceiling = execute(&mut db, &sql, None).expect("test: at the ceiling");
    assert_eq!(at_ceiling.row_count(), 3);
}
