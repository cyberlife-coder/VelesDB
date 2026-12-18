#![cfg(feature = "persistence")]
#![allow(clippy::cast_precision_loss)] // indices into f32 coordinates, deliberately

//! `search.max_results` bounds the rows a READ hands its caller (#2591), and
//! nothing else: a statement that writes (INSERT, UPSERT, UPDATE, DELETE) or
//! reads no rows for its caller (SHOW, DESCRIBE, CREATE, ...) is never
//! measured against it, before or after it runs. A write the ceiling refused
//! after it committed would report a failure for rows it had already
//! written.

use std::collections::HashMap;
use velesdb_core::{
    velesql::Parser, Database, DistanceMetric, Error, GuardRailKind, Point, VectorCollection,
    VelesConfig,
};

const DIM: usize = 4;
const POINTS: u64 = 9;
const CAP: usize = 2;

fn vector(id: u64) -> Vec<f32> {
    let f = id as f32;
    vec![f, 1.0, f * 0.5, 2.0]
}

/// A `Database` with `search.max_results = CAP` and `POINTS` rows in `docs`,
/// each carrying `cat = id % 3` (three rows per category) and `tag = "a"`.
fn capped(dir: &tempfile::TempDir) -> (Database, VectorCollection) {
    let mut config = VelesConfig::default();
    config.search.max_results = CAP;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Euclidean)
        .expect("test: create");
    let collection = db.get_vector_collection("docs").expect("test: collection");
    let points = (0..POINTS)
        .map(|id| {
            let payload = serde_json::json!({ "cat": id % 3, "tag": "a" });
            Point::new(id, vector(id), Some(payload))
        })
        .collect::<Vec<_>>();
    collection.upsert(points).expect("test: upsert");
    (db, collection)
}

fn run(
    db: &Database,
    sql: &str,
    params: &HashMap<String, serde_json::Value>,
) -> velesdb_core::Result<Vec<velesdb_core::SearchResult>> {
    db.execute_query(&Parser::parse(sql).expect("test: parse"), params)
}

fn assert_refused<T: std::fmt::Debug>(what: &str, result: velesdb_core::Result<T>) {
    match result {
        Err(Error::GuardRail {
            kind: GuardRailKind::Capacity,
            ..
        }) => {}
        other => panic!("{what}: a read above the ceiling is refused, got {other:?}"),
    }
}

fn tags(collection: &VectorCollection, ids: &[u64]) -> Vec<serde_json::Value> {
    collection
        .get(ids)
        .into_iter()
        .map(|point| point.expect("test: row").payload.expect("test: payload")["tag"].clone())
        .collect()
}

/// An UPDATE that touches more rows than the ceiling commits and reports
/// success; reading those rows back in one statement is still refused.
#[test]
fn an_update_of_more_rows_than_the_ceiling_commits_and_succeeds() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let none = HashMap::new();
    let updated = run(&db, "UPDATE docs SET tag = 'changed' WHERE cat = 0", &none);
    assert_eq!(updated.expect("test: UPDATE succeeds").len(), 3);
    assert_eq!(tags(&collection, &[0, 3, 6]), vec!["changed"; 3]);
    assert_refused(
        "a read of the updated rows",
        run(&db, "SELECT * FROM docs WHERE cat = 0", &none),
    );
}

/// INSERT and UPSERT of more rows than the ceiling commit and report
/// success, each with every row it wrote.
#[test]
fn an_insert_of_more_rows_than_the_ceiling_commits_and_succeeds() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let params = HashMap::from([("v".to_string(), serde_json::json!(vector(99)))]);
    for (verb, first) in [("INSERT", 100_u64), ("UPSERT", 200)] {
        let sql = format!(
            "{verb} INTO docs (id, vector, cat) VALUES ({first}, $v, 7), ({}, $v, 7), ({}, $v, 7)",
            first + 1,
            first + 2
        );
        let written = run(&db, &sql, &params);
        assert_eq!(written.expect("test: write succeeds").len(), 3, "{verb}");
        let ids = [first, first + 1, first + 2];
        let stored = collection.get(&ids).into_iter().flatten().count();
        assert_eq!(stored, 3, "{verb}: every row is written");
    }
    assert_refused(
        "a read of the inserted rows",
        run(&db, "SELECT * FROM docs WHERE cat = 7", &params),
    );
}

/// A DELETE of more rows than the ceiling commits and reports success.
#[test]
fn a_delete_of_more_rows_than_the_ceiling_commits_and_succeeds() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    run(&db, "DELETE FROM docs WHERE cat = 1", &HashMap::new()).expect("test: DELETE succeeds");
    let left = collection.get(&[1, 4, 7]).into_iter().flatten().count();
    assert_eq!(left, 0, "every matching row is deleted");
}

/// A statement that hands its caller no read rows is never measured
/// against the ceiling, even with a `LIMIT` set on its AST by a client
/// (the CLI REPL used to set one on every statement) and even when it lists
/// more items than the ceiling.
#[test]
fn a_statement_that_reads_no_rows_is_never_measured() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, _collection) = capped(&dir);
    for name in ["b", "c"] {
        db.create_vector_collection(name, DIM, DistanceMetric::Cosine)
            .expect("test: create");
    }
    let none = HashMap::new();
    for sql in [
        "SHOW COLLECTIONS",
        "DESCRIBE COLLECTION docs",
        "CREATE COLLECTION other (dimension = 4, metric = 'cosine')",
    ] {
        let mut query = Parser::parse(sql).expect("test: parse");
        query.select.limit = Some(100);
        let result = db.execute_query(&query, &none);
        assert!(result.is_ok(), "{sql}: {result:?}");
    }
}

/// `SELECT EDGES` is a read: its `LIMIT` above the ceiling is refused, even
/// when fewer edges exist.
#[test]
fn a_select_edges_limit_above_the_ceiling_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, _collection) = capped(&dir);
    assert_refused(
        "SELECT EDGES",
        run(&db, "SELECT EDGES FROM docs LIMIT 5", &HashMap::new()),
    );
}

/// The ceiling bounds what a statement hands its caller, not what it reads
/// on the way: a scalar subquery whose `LIMIT`, or whose default `LIMIT 10`,
/// is above the ceiling resolves, inside a read, a write and EXPLAIN
/// ANALYZE alike.
#[test]
fn a_subquery_is_never_measured_against_the_ceiling() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let none = HashMap::new();
    for inner in [
        "SELECT cat FROM docs WHERE id = 4 LIMIT 5",
        "SELECT cat FROM docs WHERE id = 4",
    ] {
        let read = format!("SELECT * FROM docs WHERE cat = ({inner}) LIMIT 1");
        let rows = run(&db, &read, &none).unwrap_or_else(|e| panic!("{read}: {e}"));
        assert_eq!(rows.len(), 1, "{read}");
        let parsed = Parser::parse(&read).expect("test: parse");
        db.explain_analyze_query(&parsed, &none)
            .unwrap_or_else(|e| panic!("EXPLAIN ANALYZE {read}: {e}"));
        let write = format!("UPDATE docs SET tag = 'sub' WHERE cat = ({inner})");
        run(&db, &write, &none).unwrap_or_else(|e| panic!("{write}: {e}"));
        assert_eq!(tags(&collection, &[1, 4, 7]), vec!["sub"; 3]);
    }
}
