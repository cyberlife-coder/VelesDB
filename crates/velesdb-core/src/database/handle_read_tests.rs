//! A collection handle's read reads its collection, whatever the statement
//! names, and returns an aggregation as one.

use std::collections::HashMap;

use super::{Database, HandleRead};
use crate::point::Point;
use crate::DistanceMetric;

/// `docs` holds ids 1..=4 priced 10..=40; `other` holds ids 101 and 102.
fn seeded(dir: &std::path::Path) -> Database {
    let db = Database::open(dir).expect("test: open");
    for name in ["docs", "other"] {
        db.create_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
    }
    let docs = (1..=4_u16).map(|id| {
        Point::new(
            u64::from(id),
            vec![1.0, f32::from(id)],
            Some(serde_json::json!({ "price": id * 10 })),
        )
    });
    db.resolve_collection("docs")
        .expect("test: docs")
        .upsert(docs)
        .expect("test: upsert docs");
    let other = [101_u64, 102].map(|id| {
        Point::new(
            id,
            vec![1.0, 0.0],
            Some(serde_json::json!({ "price": 999 })),
        )
    });
    db.resolve_collection("other")
        .expect("test: other")
        .upsert(other)
        .expect("test: upsert other");
    db
}

fn read(db: &Database, statement: &str) -> HandleRead {
    let query = crate::velesql::Parser::parse(statement)
        .unwrap_or_else(|err| panic!("test: `{statement}` parses: {err}"));
    db.execute_handle_read("docs", &query, &HashMap::new())
        .unwrap_or_else(|err| panic!("test: `{statement}` runs: {err}"))
}

fn sorted_ids(db: &Database, statement: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = read(db, statement)
        .into_rows()
        .iter()
        .map(|row| row.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn test_the_handle_reads_its_collection_whatever_the_from_names() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());

    assert_eq!(sorted_ids(&db, "SELECT * FROM kb"), vec![1, 2, 3, 4]);
    assert_eq!(
        sorted_ids(&db, "SELECT * FROM kb WHERE kb.price > 20"),
        vec![3, 4],
        "a column qualified by the written name is the handle's row's own"
    );
}

/// A `FROM` naming another collection of the database is refused: the
/// handle answered for its own rows and the caller read them as `other`'s.
#[test]
fn test_a_from_naming_another_collection_is_refused() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());

    for statement in ["SELECT * FROM other", "SELECT COUNT(*) FROM other"] {
        let query = crate::velesql::Parser::parse(statement).expect("test: parse");
        let refusal = db
            .execute_handle_read("docs", &query, &HashMap::new())
            .expect_err(statement);
        assert!(
            refusal.to_string().contains("'other'"),
            "{statement}: {refusal}"
        );
    }
}

#[test]
fn test_a_subquery_on_the_written_collection_reads_the_handle_s() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());

    // MAX(price) is 40 in docs, and no collection is named `kb`: read as
    // written, the subquery would find nothing and no row would reach it.
    assert_eq!(
        sorted_ids(
            &db,
            "SELECT * FROM kb WHERE price >= (SELECT MAX(price) FROM kb)"
        ),
        vec![4]
    );
}

#[test]
fn test_an_aggregation_through_a_handle_is_an_aggregate() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());

    let HandleRead::Aggregate(count) = read(&db, "SELECT COUNT(*) FROM kb") else {
        panic!("test: COUNT(*) is an aggregation, not a row scan");
    };
    assert_eq!(count["count"], 4, "{count}");

    let rows = read(&db, "SELECT COUNT(*) FROM kb").into_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].point.payload.as_ref().map(|p| p["count"].clone()),
        Some(serde_json::json!(4))
    );
}

#[test]
fn test_a_write_through_a_handle_is_refused_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());
    let drop = crate::velesql::Parser::parse("DROP COLLECTION other").expect("test: parse");

    let err = db
        .execute_handle_read("docs", &drop, &HashMap::new())
        .expect_err("a handle's read must not drop a collection");

    assert_eq!(err.code(), "VELES-010");
    assert!(db.resolve_collection("other").is_ok());
}

/// `execute_statement` is the routing every surface shares: an aggregation
/// through the aggregate engine — one row per group of a `GROUP BY` as rows
/// — every other statement, a MATCH whatever its `RETURN` included, as rows.
#[test]
fn test_a_statement_is_routed_by_query_is_aggregation() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());
    let run = |statement: &str| {
        let query = crate::velesql::Parser::parse(statement)
            .unwrap_or_else(|err| panic!("test: `{statement}` parses: {err}"));
        db.execute_statement(&query, &HashMap::new())
            .unwrap_or_else(|err| panic!("test: `{statement}` runs: {err}"))
    };

    let grouped = run("SELECT price, COUNT(*) AS n FROM docs GROUP BY price");
    assert!(matches!(grouped, HandleRead::Aggregate(_)), "{grouped:?}");
    assert_eq!(grouped.into_rows().len(), 4, "one row per group");

    let rows = run("SELECT * FROM other");
    assert!(matches!(rows, HandleRead::Rows(_)), "{rows:?}");

    for statement in [
        "MATCH (d) RETURN d LIMIT 2",
        "EXPLAIN SELECT COUNT(*) FROM docs",
    ] {
        let query = crate::velesql::Parser::parse(statement).expect("test: parse");
        assert!(!query.is_aggregation(), "{statement}");
    }
}

/// `execute_query` answers rows: an aggregation, whose answer is its groups,
/// is refused and pointed at `execute_statement` — it used to return the rows
/// a `COUNT(*)` counts. A malformed aggregation keeps its own code, and a
/// statement that only names one (an `EXPLAIN`) still runs.
#[test]
fn test_execute_query_refuses_an_aggregation() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let db = seeded(dir.path());
    let parse = |statement: &str| {
        crate::velesql::Parser::parse(statement)
            .unwrap_or_else(|err| panic!("test: `{statement}` parses: {err}"))
    };

    for statement in [
        "SELECT COUNT(*) FROM docs",
        "SELECT price, COUNT(*) AS n FROM docs GROUP BY price",
    ] {
        let err = db
            .execute_query(&parse(statement), &HashMap::new())
            .expect_err(statement);
        assert_eq!(err.code(), "VELES-010", "{statement}: {err}");
        assert!(err.to_string().contains("execute_statement"), "{err}");
    }

    let compound = parse("SELECT COUNT(*) FROM docs UNION SELECT * FROM other");
    let err = db
        .execute_query(&compound, &HashMap::new())
        .expect_err("an aggregate operand is refused");
    assert!(err.to_string().contains("V019"), "{err}");

    db.execute_query(&parse("EXPLAIN SELECT COUNT(*) FROM docs"), &HashMap::new())
        .expect("test: an EXPLAIN of an aggregation runs");
}
