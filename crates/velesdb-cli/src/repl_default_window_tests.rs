//! The session default `LIMIT` is core's for the statement: it never turns
//! a statement the database accepts into a refusal, a scalar aggregate gets
//! none, and an `EXPLAIN` describes the statement the session would run.

use tempfile::TempDir;

use crate::repl_execute::execute_query;
use crate::session::SessionSettings;
use crate::test_fixtures::seed_docs_capped;

/// A ranked page whose `OFFSET` leaves fewer rows above the deepest row
/// than the session default runs, with the rows that are left.
#[test]
fn a_deep_ranked_page_is_not_refused_for_the_session_default() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 1000, 3);
    let session = SessionSettings::new();
    let sql = "SELECT * FROM docs ORDER BY category OFFSET 99950";
    let result = execute_query(&db, sql, None, Some(&session))
        .unwrap_or_else(|e| panic!("{sql} runs as written: {e:#}"));
    assert_eq!(result.default_limit, Some(50));
    let refused = execute_query(
        &db,
        "SELECT * FROM docs ORDER BY category OFFSET 99995",
        None,
        Some(&session),
    )
    .expect_err("refused as written");
    assert!(format!("{refused:#}").contains("V024"), "{refused:#}");
}

/// A scalar aggregate returns one row: nothing is added or announced.
#[test]
fn a_scalar_aggregate_gets_no_default_limit() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 3);
    let result = execute_query(
        &db,
        "SELECT COUNT(*) FROM docs",
        None,
        Some(&SessionSettings::new()),
    )
    .expect("a scalar aggregate runs");
    assert_eq!(result.default_limit, None);
}

/// `EXPLAIN` shows the `LIMIT` the session would add to the statement.
#[test]
fn explain_describes_the_statement_the_session_would_run() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 3);
    let result = execute_query(
        &db,
        "EXPLAIN SELECT * FROM docs",
        None,
        Some(&SessionSettings::new()),
    )
    .expect("EXPLAIN runs");
    assert_eq!(result.default_limit, Some(50));
    let tree = result
        .rows
        .iter()
        .find_map(|row| row.get("tree").and_then(serde_json::Value::as_str))
        .expect("a plan tree");
    assert!(
        tree.contains("Limit: 50") && !tree.contains("(default)"),
        "{tree}"
    );
}
