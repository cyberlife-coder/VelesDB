//! A `NEAR` within a graph pattern that binds more rows than are scored one by
//! one ranks them whatever their ids: one past `u32::MAX`, which the bitmap an
//! index search is restricted to cannot hold, is as good an anchor as another.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use velesdb_core::collection::streaming::DeferredIndexerConfig;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

/// More anchors than are scored exactly (10 000).
const ROWS: u16 = 10_050;
const PAST_U32: u64 = 1 << 32;

/// Rows the pattern does not bind, nearer the origin than any it binds.
const UNBOUND: u16 = 400;

/// The last rows, written and not indexed yet.
const WAITING: u16 = 1_000;

/// Rows at the distances 1, 2, … of the origin after those of [`UNBOUND`], the
/// `n`-th one under `id(n)`, asked for within `MATCH (d:A)`, which binds them
/// and no other.
fn assert_nearest_are_returned(id: impl Fn(u16) -> u64) {
    let dir = tempfile::tempdir().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let row = |n| {
        let payload = json!({ "slice": n % 4, "n": n, "_labels": ["A"] });
        Point::new(id(n), vec![f32::from(n), 0.0], Some(payload))
    };
    let unbound = |n| {
        let payload = json!({ "slice": n % 4, "n": ROWS + n, "_labels": ["B"] });
        let near = f32::from(n) / f32::from(2 * UNBOUND);
        Point::new(id(ROWS + n), vec![near, 0.0], Some(payload))
    };
    let indexed = (1..=ROWS - WAITING).map(row);
    docs.upsert(indexed.chain((1..=UNBOUND).map(unbound)))
        .expect("test: rows");
    let deferred = DeferredIndexerConfig {
        enabled: true,
        merge_threshold: 100_000,
        ..DeferredIndexerConfig::default()
    };
    docs.apply_advanced_config(None, Some(Some(deferred)), None)
        .expect("test: deferred indexer");
    docs.upsert((ROWS - WAITING + 1..=ROWS).map(row))
        .expect("test: waiting rows");

    let cases: [(&str, [u16; 3]); 4] = [
        ("", [1, 2, 3]),
        ("AND slice = 0", [4, 8, 12]),
        ("AND NOT (slice = 0)", [1, 2, 3]),
        ("AND n > 9000", [9_001, 9_002, 9_003]),
    ];
    for indexed in [false, true] {
        if indexed {
            docs.create_index("slice").expect("test: index");
        }
        for (condition, nearest) in &cases {
            for order in ["", "ORDER BY similarity() DESC, n"] {
                let sql = format!(
                    "SELECT * FROM docs AS d \
                     WHERE vector NEAR $v AND MATCH (d:A) {condition} {order} LIMIT 3"
                );
                let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
                let params = HashMap::from([("v".to_owned(), json!([0.0, 0.0]))]);
                let rows = db.execute_query(&query, &params);
                let found: Vec<_> = rows
                    .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
                    .into_iter()
                    .map(|row| (row.point.id, row.score))
                    .collect();
                let expected = nearest.map(|n| (id(n), f32::from(n)));
                assert_eq!(found, expected, "{sql}, indexed: {indexed}");
            }
        }
    }
}

#[test]
fn anchors_a_bitmap_holds() {
    assert_nearest_are_returned(u64::from);
}

#[test]
fn anchors_no_bitmap_holds() {
    assert_nearest_are_returned(|n| PAST_U32 + u64::from(n));
}

#[test]
fn anchors_a_bitmap_holds_in_part() {
    assert_nearest_are_returned(|n| u64::from(n) + PAST_U32 * u64::from(n % 2));
}
