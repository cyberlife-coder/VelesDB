#![cfg(feature = "persistence")]
#![allow(clippy::cast_precision_loss)] // indices into f32 coordinates, deliberately

//! `search.max_results` is a ceiling on the rows a single call hands back
//! (#2591): a request above it is refused, never cut.
//!
//! A `k`, `top_k` or `LIMIT` above the ceiling is refused with an error that
//! names the ceiling and how to raise it, whether or not the collection holds
//! that many rows; a statement without a `LIMIT` that would hand back more
//! rows than the ceiling is refused too. The fixture always holds more rows
//! than the ceiling, so a cut would show as a short page rather than pass.
//!
//! The ceiling lives at the caller-visible boundary (typed collection
//! wrappers and `Database`), not inside the engine: compound operands, union
//! legs and MATCH candidate pools keep their own fetch windows.

use std::collections::HashMap;
use velesdb_core::{
    velesql::Parser, Database, DistanceMetric, Error, GuardRailKind, Point, StorageMode,
    VectorCollection, VelesConfig,
};

const DIM: usize = 8;
const POINTS: u64 = 64;
const CAP: usize = 2;

/// Deterministic pseudo-random coordinates; the fixture must not change
/// between runs.
fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 10_000) as f32 / 10_000.0
        })
        .collect()
}

fn points() -> Vec<Point> {
    (0..POINTS)
        .map(|id| {
            let payload = serde_json::json!({ "cat": id % 2, "text": format!("row {id}") });
            Point::new(id, vector(id), Some(payload))
        })
        .collect()
}

/// A `Database` opened with `search.max_results = CAP`, with `POINTS` points in
/// `docs` (each carrying `cat = id % 2` for the filtered path).
fn capped(dir: &tempfile::TempDir) -> (Database, VectorCollection) {
    let mut config = VelesConfig::default();
    config.search.max_results = CAP;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Euclidean)
        .expect("test: create");
    let collection = db.get_vector_collection("docs").expect("test: collection");
    collection.upsert(points()).expect("test: upsert");
    (db, collection)
}

/// The refusal of a request above the ceiling: a caller's guard-rail error
/// that names the ceiling, its value and how to raise it.
fn assert_refused<T: std::fmt::Debug>(what: &str, result: velesdb_core::Result<T>) {
    match result {
        Err(
            error @ Error::GuardRail {
                kind: GuardRailKind::Capacity,
                ..
            },
        ) => {
            let message = error.to_string();
            assert!(
                message.contains("search.max_results") && message.contains(&CAP.to_string()),
                "{what}: the refusal names the ceiling and its value: {message}"
            );
            assert!(error.is_caller_error(), "{what}: the caller asked too much");
        }
        other => panic!("{what}: a request above the ceiling is refused, got {other:?}"),
    }
}

fn filter() -> velesdb_core::filter::Filter {
    velesdb_core::filter::Filter::new(velesdb_core::filter::Condition::eq(
        "cat",
        serde_json::json!(0),
    ))
}

/// Every raw search surface (`/search`, the SDKs' `search`) refuses a `k`
/// above the ceiling instead of returning the first `CAP` rows.
#[test]
fn a_search_above_the_ceiling_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (_db, collection) = capped(&dir);
    let q = vector(POINTS + 1);
    let k = CAP + 1;
    assert_refused("search", collection.search(&q, k));
    assert_refused(
        "search_with_filter",
        collection.search_with_filter(&q, k, &filter()),
    );
    assert_refused("search_ids", collection.search_ids(&q, k));
    assert_refused(
        "search_batch_parallel",
        collection.search_batch_parallel(&[q.as_slice()], k),
    );
    assert_refused("text_search", collection.text_search("row", k));
}

/// A `VelesQL` `LIMIT` above the ceiling is refused on every entry point,
/// even when fewer rows match than the ceiling allows.
#[test]
fn a_velesql_limit_above_the_ceiling_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let params = HashMap::new();
    for sql in [
        "SELECT * FROM docs LIMIT 10",
        "SELECT * FROM docs WHERE id = 1 LIMIT 10",
        "SELECT * FROM docs WHERE id = 1 UNION SELECT * FROM docs WHERE id = 2 LIMIT 10",
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        assert_refused(sql, db.execute_query(&query, &params));
        assert_refused(sql, collection.execute_query(&query, &params));
        assert_refused(sql, collection.execute_query_str(sql, &params));
    }
}

/// A statement without a `LIMIT` that would hand back more rows than the
/// ceiling is refused: the default `LIMIT 10` of a SELECT, and a MATCH, which
/// has no implicit `LIMIT`.
#[test]
fn a_statement_returning_more_rows_than_the_ceiling_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let params = HashMap::from([("_collection".to_string(), serde_json::json!("docs"))]);
    for sql in ["SELECT * FROM docs", "MATCH (n) RETURN n"] {
        let query = Parser::parse(sql).expect("test: parse");
        assert_refused(sql, db.execute_query(&query, &params));
    }
    let query = Parser::parse("MATCH (n) RETURN n").expect("test: parse");
    let clause = query.match_clause.as_ref().expect("test: match clause");
    assert_refused(
        "execute_match",
        collection.execute_match(clause, &HashMap::new()),
    );
    assert_refused(
        "match_query",
        db.match_query("docs", clause, &HashMap::new(), None),
    );
}

/// A RETURN `LIMIT` above the ceiling is refused on the MATCH surfaces (REST
/// `/match`, the SDKs), with and without a query vector.
#[test]
fn a_match_limit_above_the_ceiling_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let query = Parser::parse("MATCH (n) RETURN n LIMIT 10").expect("test: parse");
    let clause = query.match_clause.as_ref().expect("test: match clause");
    let none = HashMap::new();
    assert_refused("execute_match", collection.execute_match(clause, &none));
    assert_refused(
        "match_query_ordered",
        collection.match_query_ordered(clause, &none),
    );
    assert_refused("match_query", db.match_query("docs", clause, &none, None));
    let probe = vector(0);
    let scoring = velesdb_core::MatchScoring {
        vector: &probe,
        threshold: None,
    };
    assert_refused(
        "scored match_query",
        db.match_query("docs", clause, &none, Some(scoring)),
    );
}

/// Control: a request at or below the ceiling returns what it asked for.
#[test]
fn a_request_within_the_ceiling_is_answered_in_full() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = capped(&dir);
    let q = vector(POINTS + 1);
    assert_eq!(collection.search(&q, CAP).expect("test: search").len(), CAP);
    assert_eq!(collection.search(&q, 1).expect("test: search").len(), 1);
    let query = Parser::parse(&format!("SELECT * FROM docs LIMIT {CAP}")).expect("test: parse");
    let rows = db
        .execute_query(&query, &HashMap::new())
        .expect("test: run");
    assert_eq!(rows.len(), CAP);
    let query = Parser::parse("MATCH (n) RETURN n LIMIT 2").expect("test: parse");
    let clause = query.match_clause.as_ref().expect("test: match clause");
    let rows = collection
        .execute_match(clause, &HashMap::new())
        .expect("test: match");
    assert_eq!(rows.len(), CAP);
}

/// Control: the default ceiling (1000) is far above the `k` asked here.
#[test]
fn a_default_config_keeps_full_k() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let db = Database::open_with_config(dir.path(), VelesConfig::default()).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Euclidean)
        .expect("test: create");
    let collection = db.get_vector_collection("docs").expect("test: collection");
    collection.upsert(points()).expect("test: upsert");
    let results = collection
        .search(&vector(POINTS + 1), 10)
        .expect("test: search");
    assert_eq!(results.len(), 10);
}

/// A collection opened directly, without a `Database`, has no
/// `search.max_results` ceiling: a `k` past the default ceiling returns every
/// row.
#[test]
fn a_direct_collection_has_no_result_ceiling() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let collection = VectorCollection::create(
        dir.path().join("docs"),
        "docs",
        DIM,
        DistanceMetric::Euclidean,
        StorageMode::Full,
    )
    .expect("test: create");
    collection.upsert(points()).expect("test: upsert");
    let rows = collection
        .search(&vector(POINTS + 1), 5_000)
        .expect("test: search");
    assert_eq!(rows.len(), usize::try_from(POINTS).expect("test: count"));
}

/// Every engine, a collection opened on its own included, refuses a `LIMIT`
/// above `MAX_SELECT_LIMIT` at validation (`V024`) instead of cutting it.
#[test]
fn a_limit_above_the_select_ceiling_is_refused_everywhere() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let collection = VectorCollection::create(
        dir.path().join("docs"),
        "docs",
        DIM,
        DistanceMetric::Euclidean,
        StorageMode::Full,
    )
    .expect("test: create");
    collection.upsert(points()).expect("test: upsert");
    let max = velesdb_core::velesql::MAX_SELECT_LIMIT;
    let params = HashMap::new();
    for sql in [
        format!("SELECT * FROM docs LIMIT {}", max + 1),
        format!("MATCH (n) RETURN n LIMIT {}", max + 1),
    ] {
        let error = collection
            .execute_query_str(&sql, &params)
            .expect_err("test: refused");
        assert!(error.to_string().contains("V024"), "{sql}: {error}");
    }
    let sql = format!("SELECT * FROM docs LIMIT {max}");
    let rows = collection
        .execute_query_str(&sql, &params)
        .expect("test: at the ceiling");
    assert_eq!(rows.len(), usize::try_from(POINTS).expect("test: count"));
}
