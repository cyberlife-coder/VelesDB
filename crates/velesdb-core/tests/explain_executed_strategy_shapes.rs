//! `executed_filter_strategy` on every statement shape, at every collection
//! size (`VELESQL_SPEC`, EXPLAIN ANALYZE, `executed_filter_strategy`): it is
//! present exactly when the single SELECT ran a vector search whose rows a
//! predicate decides — a metadata filter, a graph predicate's anchors, a
//! `similarity()` threshold — the base read of a JOIN included; it is
//! absent when none ran.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

/// Shapes that run a vector search whose rows a predicate decides.
const RECORDED: &[&str] = &[
    "SELECT * FROM docs WHERE vector NEAR $v AND x > 2 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND s10 = 1 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND x = 99999 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' LIMIT 3 WITH (mode = 'perfect')",
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' LIMIT 3 WITH (mode = 'fast')",
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' LIMIT 3 WITH (rerank = true)",
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' LIMIT 3 OFFSET 2",
    "SELECT * FROM docs WHERE vector NEAR $v AND id = 3 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND id IN (2, 3, 4) LIMIT 3",
    "SELECT * FROM docs WHERE similarity(vector, $v) > 0.1 AND cat = 'a' LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'zebra' AND cat = 'a' LIMIT 3",
    "SELECT * FROM docs AS d WHERE vector NEAR $v AND MATCH (d)-[:REL]->(y) LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND x = (SELECT MAX(x) FROM other) LIMIT 3",
    "SELECT DISTINCT cat FROM docs WHERE vector NEAR $v AND x > 2 LIMIT 3",
    "SELECT * FROM docs JOIN other ON docs.id = other.id \
     WHERE vector NEAR $v AND docs.x > 2 LIMIT 3",
];

/// Shapes that run none: an ordered scan, a text `MATCH` fused with a
/// `NEAR` (a boost, no filter), an aggregation (a `NEAR` ranks nothing
/// there), a `NEAR` alone, no `NEAR`, a compound, a MATCH.
const OMITTED: &[&str] = &[
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' \
     ORDER BY similarity(vector, $v) DESC LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a' ORDER BY x DESC LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'zebra' LIMIT 3",
    "SELECT COUNT(*) FROM docs WHERE vector NEAR $v AND x > 2 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v LIMIT 3",
    "SELECT * FROM docs WHERE x > 2 LIMIT 3",
    "SELECT * FROM docs WHERE vector NEAR $v AND x > 2 LIMIT 3 \
     UNION SELECT * FROM docs WHERE x = 1",
    "MATCH (a)-[:REL]->(b) WHERE similarity(a.vector, $v) > 0.1 RETURN a LIMIT 3",
];

/// `docs` and `other`: `n` points with `cat`, `x`, `s10` and `content`, an
/// edge `REL` from 1 to 2 once there are two; `cat`, `x`, `s10` indexed
/// when `indexed`.
fn fixture(n: u64, indexed: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        let points = (1..=n).map(|id| {
            let vector = vec![1.0, small(id % 97) * 0.01, small(id % 13) * 0.1, 0.0];
            let payload = json!({
                "cat": if id % 2 == 0 { "a" } else { "b" },
                "x": id,
                "s10": u8::from(id % 10 == 0),
                "content": if id % 7 == 0 { "zebra stripe" } else { "plain row" },
            });
            Point::new(id, vector, Some(payload))
        });
        collection.upsert(points).expect("test: upsert");
        if n >= 2 {
            let edge = GraphEdge::new(100, 1, 2, "REL").expect("test: edge");
            collection.add_edge(edge).expect("test: add edge");
        }
        if indexed && name == "docs" {
            for field in ["cat", "x", "s10"] {
                collection.create_index(field).expect("test: index");
            }
        }
    }
    (dir, db)
}

/// `value` (under 256) as a float.
fn small(value: u64) -> f32 {
    f32::from(u8::try_from(value).expect("test: under 256"))
}

fn ran(db: &Database, sql: &str) -> Option<String> {
    let mut params = HashMap::from([("v".to_string(), json!([1.0, 0.1, 0.0, 0.0]))]);
    if sql.starts_with("MATCH") {
        params.insert("_collection".to_string(), json!("docs"));
    }
    let query = Parser::parse(sql).expect("test: parse");
    let analyzed = db
        .explain_analyze_query(&query, &params)
        .unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let stats = analyzed.actual_stats.expect("test: stats");
    stats
        .executed_filter_strategy
        .map(|strategy| strategy.as_str().to_string())
}

#[test]
fn the_strategy_is_reported_exactly_when_a_filtered_vector_search_ran() {
    let mut wrong = Vec::new();
    for n in [0, 1, 6, 50, 500, 5000] {
        for indexed in [false, true] {
            let (_dir, db) = fixture(n, indexed);
            for (shapes, recorded) in [(RECORDED, true), (OMITTED, false)] {
                for sql in shapes {
                    let strategy = ran(&db, sql);
                    if strategy.is_some() != recorded {
                        wrong.push(format!("n={n} indexed={indexed} {strategy:?}: {sql}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
