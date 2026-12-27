//! The session `max_results` is the default `LIMIT` of a read written
//! without one — never a cap on a `LIMIT` the user wrote, never a `LIMIT` on
//! a statement that reads no rows — and it cannot be set above the
//! database's `search.max_results`.

use tempfile::TempDir;

use crate::repl::ReplConfig;
use crate::repl_commands::CommandResult;
use crate::repl_execute::execute_query;
use crate::session::SessionSettings;
use crate::test_fixtures::{seed_docs, seed_docs_capped};

/// `\set max_results` above the database's `search.max_results` (1,000 by
/// default) is refused when it is set, naming the ceiling; the session keeps
/// its value.
#[test]
fn a_max_results_above_the_ceiling_is_refused_when_set() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 3);
    let mut config = ReplConfig::default();
    let refused =
        crate::repl_config_cmds::cmd_set(&db, &mut config, &["\\set", "max_results", "2000"]);
    match refused {
        CommandResult::Error(message) => {
            assert!(message.contains("search.max_results"), "{message}");
        }
        _ => panic!("max_results 2000 above a ceiling of 1000 must be refused"),
    }
    assert_eq!(config.session.max_results(), 100);
    let set = crate::repl_config_cmds::cmd_set(&db, &mut config, &["\\set", "max_results", "1000"]);
    assert!(matches!(set, CommandResult::Continue));
    assert_eq!(config.session.max_results(), 1000);
}

/// A SELECT written without a `LIMIT` gets the session default, at most the
/// database's ceiling, and the result says so; a ceiling below the session
/// default of 100 does not refuse it.
#[test]
fn a_bare_select_gets_the_session_default_at_most_the_ceiling() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 60);
    let session = SessionSettings::new();
    let result = execute_query(&db, "SELECT category FROM docs", None, Some(&session))
        .expect("a bare SELECT runs under a ceiling below the session default");
    assert_eq!(result.rows.len(), 50);
    assert_eq!(result.default_limit, Some(50));
}

/// A MATCH written without a `RETURN` `LIMIT` gets the session default too.
#[test]
fn a_bare_match_gets_the_session_default() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 60);
    let session = SessionSettings::new();
    let result = execute_query(&db, "MATCH (n) RETURN n", Some("docs"), Some(&session))
        .expect("a bare MATCH runs");
    assert_eq!(result.rows.len(), 50);
    assert_eq!(result.default_limit, Some(50));
}

/// A `LIMIT` the user wrote is never lowered to the session `max_results`.
#[test]
fn a_user_limit_is_never_lowered() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs(&dir, 10);
    let mut session = SessionSettings::new();
    session.set("max_results", "2").expect("set max_results");
    let result = execute_query(
        &db,
        "SELECT category FROM docs LIMIT 5",
        None,
        Some(&session),
    )
    .expect("the written LIMIT runs");
    assert_eq!(result.rows.len(), 5);
    assert_eq!(result.default_limit, None);
}

/// A `LIMIT` the user wrote above the ceiling is refused, and the refusal
/// names that `LIMIT`.
#[test]
fn a_user_limit_above_the_ceiling_is_refused_naming_it() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 60);
    let session = SessionSettings::new();
    let refused = execute_query(
        &db,
        "SELECT category FROM docs LIMIT 70",
        None,
        Some(&session),
    )
    .expect_err("LIMIT 70 is above a ceiling of 50");
    let message = format!("{refused:#}");
    assert!(
        message.contains("LIMIT 70") && message.contains("search.max_results"),
        "{message}"
    );
}

/// A statement that reads no rows gets no `LIMIT`, so a ceiling below the
/// session default refuses none of them; a filtered SELECT gets the
/// default and runs.
#[test]
fn a_statement_that_reads_no_rows_gets_no_limit() {
    let dir = TempDir::new().expect("temp dir");
    let db = seed_docs_capped(&dir, 50, 3);
    let session = SessionSettings::new();
    for sql in [
        "SHOW COLLECTIONS",
        "CREATE COLLECTION other (dimension = 4, metric = 'cosine')",
        "DESCRIBE COLLECTION docs",
    ] {
        let result = execute_query(&db, sql, None, Some(&session)).expect(sql);
        assert_eq!(result.default_limit, None, "{sql}");
    }
    let result = execute_query(&db, "SELECT * FROM docs WHERE id = 1", None, Some(&session))
        .expect("a filtered SELECT runs");
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.default_limit, Some(50));
}
