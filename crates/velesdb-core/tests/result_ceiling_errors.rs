#![cfg(feature = "persistence")]

//! On a `Database`, a request for more rows than one request returns fails
//! with one error class whatever the surface and however far above the
//! bound it asks: `VELES-027` (`GuardRail` / `Capacity`), naming
//! `search.max_results` — the binding bound on a `Database`, since it is at
//! most 10,000, below `MAX_SELECT_LIMIT`. `V024` stays the refusal of an
//! engine with no `Database` (the WASM executor).

use std::collections::HashMap;
use velesdb_core::{
    velesql::Parser, Database, DistanceMetric, Error, GuardRailKind, Point, VectorCollection,
};

/// Above the default `search.max_results` (1000), then above
/// `MAX_SELECT_LIMIT` (100,000) too.
const ASKS: [u64; 2] = [5_000, 200_000];

fn docs(dir: &tempfile::TempDir) -> (Database, VectorCollection) {
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: create");
    let collection = db.get_vector_collection("docs").expect("test: collection");
    let points = (1..=3).map(|id| {
        let payload = serde_json::json!({ "cat": id % 2 });
        Point::new(id, vec![1.0, 0.5], Some(payload))
    });
    collection
        .upsert(points.collect::<Vec<_>>())
        .expect("test: upsert");
    (db, collection)
}

fn assert_capacity<T: std::fmt::Debug>(what: &str, result: velesdb_core::Result<T>) {
    let error = result.expect_err(what);
    assert_eq!(error.code(), "VELES-027", "{what}: {error}");
    assert!(
        matches!(
            &error,
            Error::GuardRail {
                kind: GuardRailKind::Capacity,
                message,
            } if message.contains("search.max_results (1000)")
                && message.contains("ask for at most 1000")
                && message.contains("raise search.max_results (at most 10000)")
        ),
        "{what}: one error class naming search.max_results and its remedy, got {error:?}"
    );
}

#[test]
fn a_limit_too_large_is_one_error_on_every_database_surface() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = docs(&dir);
    let none = HashMap::new();
    for ask in ASKS {
        let select = format!("SELECT * FROM docs LIMIT {ask}");
        let parsed = Parser::parse(&select).expect("test: parse");
        assert_capacity(&select, db.execute_query(&parsed, &none));
        assert_capacity("collection", collection.execute_query(&parsed, &none));
        let groups = format!("SELECT cat, COUNT(*) FROM docs GROUP BY cat LIMIT {ask}");
        let parsed = Parser::parse(&groups).expect("test: parse");
        assert_capacity(&groups, db.execute_aggregate(&parsed, &none));
        let walk = format!("MATCH (n) RETURN n LIMIT {ask}");
        let clause = Parser::parse(&walk)
            .expect("test: parse")
            .match_clause
            .expect("test: MATCH clause");
        assert_capacity(&walk, db.match_query("docs", &clause, &none, None));
        let k = usize::try_from(ask).expect("test: k");
        assert_capacity("typed search", collection.search(&[1.0, 0.5], k));
    }
}
