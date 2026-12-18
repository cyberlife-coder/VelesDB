//! The ceiling owner: which statements it measures, and when.

use std::cell::Cell;

use super::{aggregate_rows, within_ceiling, within_limit};
use crate::error::{Error, GuardRailKind, Result};
use crate::velesql::{Parser, Query};

const CEILING: usize = 2;

fn parse(sql: &str) -> Query {
    Parser::parse(sql).unwrap_or_else(|e| panic!("test: parse {sql}: {e}"))
}

fn is_refused<T>(result: &Result<T>) -> bool {
    matches!(
        result,
        Err(Error::GuardRail {
            kind: GuardRailKind::Capacity,
            ..
        })
    )
}

/// `query` run within the ceiling by a read that answers `rows` rows, and
/// whether that read ran.
fn run(query: &Query, rows: usize) -> (Result<usize>, bool) {
    let ran = Cell::new(false);
    let answer = within_ceiling(
        query,
        CEILING,
        || {
            ran.set(true);
            Ok(rows)
        },
        |rows| *rows,
    );
    (answer, ran.get())
}

/// A read's `LIMIT` above the ceiling is refused before the read runs, even
/// when it would return fewer rows; the refusal names that `LIMIT`.
#[test]
fn a_read_limit_above_the_ceiling_is_refused_before_it_runs() {
    for sql in [
        "SELECT * FROM docs LIMIT 3",
        "MATCH (n) RETURN n LIMIT 3",
        "SELECT EDGES FROM docs LIMIT 3",
        "SELECT * FROM a UNION SELECT * FROM b LIMIT 3",
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat LIMIT 3",
    ] {
        let (answer, ran) = run(&parse(sql), 0);
        assert!(is_refused(&answer), "{sql}: {answer:?}");
        assert!(!ran, "{sql}: the read ran");
        let message = answer.expect_err("refused").to_string();
        assert!(message.contains("LIMIT 3"), "{sql}: {message}");
    }
}

/// A read that returns more rows than the ceiling is refused after it runs;
/// one at the ceiling is answered.
#[test]
fn a_read_returning_more_rows_than_the_ceiling_is_refused() {
    for sql in [
        "SELECT * FROM docs",
        "MATCH (n) RETURN n",
        "SELECT EDGES FROM docs",
    ] {
        let query = parse(sql);
        let (answer, ran) = run(&query, CEILING + 1);
        assert!(is_refused(&answer) && ran, "{sql}: {answer:?}");
        let (answer, _) = run(&query, CEILING);
        assert_eq!(answer.expect(sql), CEILING);
    }
}

/// A statement that is not a read is never measured: not its `LIMIT` (set
/// on its AST by a client), not the rows it hands back.
#[test]
fn a_statement_that_is_not_a_read_is_never_measured() {
    for sql in [
        "UPDATE docs SET tag = 'x' WHERE cat = 0",
        "DELETE FROM docs WHERE cat = 0",
        "SHOW COLLECTIONS",
        "DESCRIBE COLLECTION docs",
        "CREATE COLLECTION other (dimension = 4, metric = 'cosine')",
        "FLUSH",
    ] {
        let mut query = parse(sql);
        query.select.limit = Some(100);
        let (answer, ran) = run(&query, 100);
        assert_eq!(answer.expect(sql), 100, "{sql}");
        assert!(ran, "{sql}");
    }
}

/// The `LIMIT` of a MATCH run through its own API is measured as a
/// statement's is.
#[test]
fn a_limit_is_measured_before_and_the_rows_after() {
    let refused = within_limit(Some(3), CEILING, || Ok(0_usize), |rows| *rows);
    assert!(is_refused(&refused));
    let refused = within_limit(None, CEILING, || Ok(3_usize), |rows| *rows);
    assert!(is_refused(&refused));
    let answered = within_limit(Some(2), CEILING, || Ok(2_usize), |rows| *rows);
    assert_eq!(answered.expect("within"), 2);
}

/// An aggregation answers one row per group, one for a scalar aggregate.
#[test]
fn an_aggregation_counts_its_groups() {
    assert_eq!(aggregate_rows(&serde_json::json!([{}, {}, {}])), 3);
    assert_eq!(aggregate_rows(&serde_json::json!({ "count": 9 })), 1);
}
