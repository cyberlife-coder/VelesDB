#![cfg(feature = "persistence")]

//! An aggregation is a read like any other (#2591): on a `Database`, and on
//! every collection it serves, a `LIMIT` above `search.max_results` is
//! refused before it runs, and an answer with more groups than the ceiling
//! after; nothing is cut. A scalar aggregate answers one row.

use std::collections::HashMap;
use velesdb_core::{
    velesql::Parser, Database, DistanceMetric, Error, GuardRailKind, Point, VelesConfig,
};

const CAP: usize = 2;

/// Nine rows in three categories (`cat = id % 3`) under a ceiling of two.
fn capped(dir: &tempfile::TempDir) -> Database {
    let mut config = VelesConfig::default();
    config.search.max_results = CAP;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let points = (0..9_u64)
        .map(|id| {
            let payload = serde_json::json!({ "cat": id % 3 });
            Point::new(id, vec![1.0, 2.0], Some(payload))
        })
        .collect::<Vec<_>>();
    db.get_vector_collection("docs")
        .expect("test: collection")
        .upsert(points)
        .expect("test: upsert");
    db
}

fn is_refused(result: &velesdb_core::Result<serde_json::Value>) -> bool {
    matches!(
        result,
        Err(Error::GuardRail {
            kind: GuardRailKind::Capacity,
            ..
        })
    )
}

/// What each entry point answers `sql`: `Database::execute_aggregate` (REST
/// `/query`, the CLI, Python, Tauri), a typed vector collection's and an
/// any-type collection handle's.
fn answers(
    db: &Database,
    sql: &str,
) -> Vec<(&'static str, velesdb_core::Result<serde_json::Value>)> {
    let query = Parser::parse(sql).expect("test: parse");
    let none = HashMap::new();
    let typed = db.get_vector_collection("docs").expect("test: collection");
    let any = db.get_any_collection("docs").expect("test: any collection");
    vec![
        ("database", db.execute_aggregate(&query, &none)),
        ("vector collection", typed.execute_aggregate(&query, &none)),
        ("any collection", any.execute_aggregate(&query, &none)),
    ]
}

#[test]
fn an_aggregation_above_the_ceiling_is_refused_on_every_entry_point() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let db = capped(&dir);
    for sql in [
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat",
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat LIMIT 500",
        "SELECT cat, COUNT(*) FROM docs WHERE cat = 0 GROUP BY cat LIMIT 3",
    ] {
        for (entry, answer) in answers(&db, sql) {
            assert!(is_refused(&answer), "{entry}: {sql}: {answer:?}");
        }
    }
}

#[test]
fn an_aggregation_within_the_ceiling_is_answered_in_full() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let db = capped(&dir);
    for (sql, groups) in [
        ("SELECT cat, COUNT(*) FROM docs GROUP BY cat LIMIT 2", 2),
        ("SELECT COUNT(*) FROM docs", 1),
    ] {
        for (entry, answer) in answers(&db, sql) {
            let answer = answer.unwrap_or_else(|e| panic!("{entry}: {sql}: {e}"));
            let rows = answer.as_array().map_or(1, Vec::len);
            assert_eq!(rows, groups, "{entry}: {sql}");
        }
    }
}
