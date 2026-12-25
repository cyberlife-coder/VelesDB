//! A filtered `NEAR` returns `min(LIMIT, matches)` rows, whatever it asks.
//!
//! The read asked the index for a candidate budget sized by an estimated
//! selectivity (0.5 for a filter no index answers) and stopped once that
//! many live candidates were judged, however few matched: a filter passing
//! 6 of 3 000 points returned 2 of 5 rows, and `[]` under any `WITH`
//! option. Asking for a higher quality must never return fewer rows. These
//! cases are the reviewers' probe shapes, then a sweep over selectivities,
//! limits and options, with and without an index on the filtered field.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

const DIM: usize = 8;
const POINTS: u64 = 3_000;

const WITH: [&str; 7] = [
    "",
    " WITH (mode = 'fast')",
    " WITH (mode = 'accurate')",
    " WITH (rerank = true)",
    " WITH (rerank = false)",
    " WITH (ef_search = 512)",
    " WITH (ef_search = 16)",
];

fn vector(id: u64) -> Vec<f32> {
    let mut x = id.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            f32::from(u16::try_from(x % 10_000).expect("test: below 10 000")) / 1_000.0 + 0.01
        })
        .collect()
}

fn database(indexed: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Euclidean)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: collection");
    if indexed {
        for field in ["rare", "rarer", "every"] {
            docs.create_index(field).expect("test: index");
        }
    }
    let points: Vec<Point> = (0..POINTS)
        .map(|id| {
            let every: Vec<u64> = [2, 10, 50, 100, 1_000]
                .into_iter()
                .filter(|d| id % d == 0)
                .collect();
            let payload = json!({
                "rare": if id % 500 == 0 { "r" } else { "z" },
                "rarer": if id % 1_000 == 0 { "r" } else { "z" },
                "every": every,
            });
            Point::new(id, vector(id), Some(payload))
        })
        .collect();
    docs.upsert(points).expect("test: upsert");
    (dir, db)
}

fn ids(db: &Database, sql: &str) -> Vec<u64> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let params = HashMap::from([("v".to_string(), json!(vector(99_999)))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .into_iter()
        .map(|hit| hit.point.id)
        .collect()
}

/// The `limit` nearest of the ids `matches` accepts, by exact distance.
fn exact(matches: impl Fn(u64) -> bool, limit: usize) -> Vec<u64> {
    let query = vector(99_999);
    let mut scored: Vec<(f32, u64)> = (0..POINTS)
        .filter(|id| matches(*id))
        .map(|id| {
            let d: f32 = vector(id)
                .iter()
                .zip(&query)
                .map(|(a, b)| (a - b) * (a - b))
                .sum();
            (d, id)
        })
        .collect();
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.into_iter().take(limit).map(|(_, id)| id).collect()
}

/// The probe: 6 and 3 matches among 3 000 points, `LIMIT` 2, 5 and 10,
/// under every option. Each read returns the exact nearest matches.
#[test]
fn a_selective_filter_returns_every_match_the_limit_allows() {
    for indexed in [false, true] {
        let (_dir, db) = database(indexed);
        for (field, every) in [("rare", 500), ("rarer", 1_000)] {
            for limit in [2, 5, 10] {
                let want = exact(|id| id % every == 0, limit);
                for with in WITH {
                    let sql = format!(
                        "SELECT * FROM docs WHERE vector NEAR $v AND {field} = 'r' \
                         LIMIT {limit}{with}"
                    );
                    assert_eq!(ids(&db, &sql), want, "indexed={indexed}: {sql}");
                }
            }
        }
    }
}

/// Every selectivity from 1/1000 to 1/2, every limit, every option: the
/// read returns `min(LIMIT, matches)` rows, each a match.
#[test]
fn a_filtered_near_returns_min_limit_matches_at_every_selectivity() {
    for indexed in [false, true] {
        let (_dir, db) = database(indexed);
        for every in [2_u64, 10, 50, 100, 1_000] {
            let matches = usize::try_from(POINTS.div_ceil(every)).expect("test: a count");
            for limit in [1, 7, 40] {
                for with in WITH {
                    let sql = format!(
                        "SELECT * FROM docs WHERE vector NEAR $v AND every CONTAINS {every} \
                         LIMIT {limit}{with}"
                    );
                    let got = ids(&db, &sql);
                    assert_eq!(got.len(), limit.min(matches), "indexed={indexed}: {sql}");
                    assert!(
                        got.iter().all(|id| id % every == 0),
                        "indexed={indexed}: {sql}: {got:?}"
                    );
                }
            }
        }
    }
}

/// A filter nothing matches returns no row, and one matching every point
/// the nearest rows.
#[test]
fn an_empty_and_a_full_filter_answer_exactly() {
    let (_dir, db) = database(false);
    for with in WITH {
        let none = format!("SELECT * FROM docs WHERE vector NEAR $v AND rare = 'q' LIMIT 5{with}");
        assert!(ids(&db, &none).is_empty(), "{none}");
        let all = format!(
            "SELECT * FROM docs WHERE vector NEAR $v AND (rare = 'z' OR rare = 'r') \
             LIMIT 5{with}"
        );
        assert_eq!(ids(&db, &all).len(), 5, "{all}");
    }
}
