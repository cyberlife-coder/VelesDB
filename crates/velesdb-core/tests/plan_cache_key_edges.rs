//! The edges of the plan key (`docs/guides/CORE_QUERY_PLAN_CACHE.md`): a graph range
//! index moves it as every index does, a set-operation operand's `FROM` name
//! stays out of it, and a subquery that returns a row's column — not an
//! aggregate — caches no plan either.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use velesdb_core::velesql::{Parser, Query};
use velesdb_core::{Database, DistanceMetric, Point};

const READ: &str = "SELECT * FROM docs WHERE x = 3 LIMIT 3";

/// `docs` and `other`: points 1..6, `x = id`.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert((1..=6_u8).map(|id| {
                let vector = vec![1.0, f32::from(id) * 0.1, 0.0, 0.0];
                Point::new(u64::from(id), vector, Some(json!({ "x": id })))
            }))
            .expect("test: upsert");
    }
    (dir, db)
}

fn parse(sql: &str) -> Query {
    Parser::parse(sql).expect("test: parse")
}

#[test]
fn a_graph_range_index_moves_the_key_when_made_and_when_dropped() {
    let (_dir, db) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let read = parse(READ);
    let before = db.build_plan_key(&read);
    docs.create_range_index("Doc", "x").expect("test: create");
    let created = db.build_plan_key(&read);
    assert_ne!(before, created, "create_range_index");
    assert!(docs.drop_index("Doc", "x").expect("test: drop"));
    assert_ne!(created, db.build_plan_key(&read), "drop_index");
}

#[test]
fn an_operands_from_name_is_no_part_of_the_key() {
    let (_dir, db) = fixture();
    let key = |sql: &str| db.build_plan_key(&parse(sql));
    let plain = key("SELECT * FROM docs UNION SELECT * FROM other");
    assert_eq!(
        plain,
        key("SELECT * FROM docs UNION SELECT * FROM other AS o")
    );
    assert_eq!(
        plain,
        key("SELECT * FROM docs AS d UNION SELECT * FROM other AS o")
    );
    assert_ne!(plain, key("SELECT * FROM docs UNION SELECT * FROM docs"));
}

#[test]
fn a_subquery_that_returns_a_column_caches_no_plan() {
    let (_dir, db) = fixture();
    let run = |sql: &str| {
        let rows = db.execute_query(&parse(sql), &HashMap::new());
        rows.expect("test: run").len()
    };
    let cached = || {
        let stats = db.plan_cache().stats();
        stats.l1_size + stats.l2_size
    };
    let inner = "SELECT x FROM other WHERE x = 3 LIMIT 1";
    assert_eq!(run(&format!("SELECT * FROM docs WHERE x = ({inner})")), 1);
    assert_eq!(cached(), 0, "neither the statement nor its subquery");
    // The control: the same read, run on its own, is cached.
    assert_eq!(run(inner), 1);
    assert_ne!(cached(), 0);
}
