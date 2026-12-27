//! What the compiled plan cache keys a plan by, on its edges
//! (`VELESQL_SPEC`, EXPLAIN; `docs/guides/CORE_QUERY_PLAN_CACHE.md`):
//!
//! - the index set a plan reads: `CREATE INDEX` and `DROP INDEX` each move
//!   the key, on every path that changes the set, so the next plan is built
//!   on the indexes the collection has;
//! - nothing resolved at run time: a statement with a scalar subquery is
//!   never cached, neither as written nor as its resolution writes it;
//! - every value the statement carries: only the names its `FROM`s go by
//!   are left out of the key, never a value under a map key of that name.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::{Parser, Query, QueryPlan};
use velesdb_core::{Database, DistanceMetric, Point};

type Params = HashMap<String, Value>;

const INDEXED_READ: &str = "SELECT * FROM docs WHERE x = 3 LIMIT 3";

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

fn run(db: &Database, sql: &str) {
    db.execute_query(&parse(sql), &Params::new())
        .expect("test: run");
}

fn plan(db: &Database, sql: &str) -> QueryPlan {
    db.explain_query(&parse(sql)).expect("test: plan")
}

fn reads_an_index(plan: &QueryPlan) -> bool {
    plan.to_tree().contains("IndexLookup")
}

#[test]
fn create_index_and_drop_index_each_move_the_key() {
    let (_dir, db) = fixture();
    run(&db, INDEXED_READ);
    let before = plan(&db, INDEXED_READ);
    assert_eq!(before.cache_hit, Some(true), "a run caches its plan");
    assert!(!reads_an_index(&before), "{}", before.to_tree());

    run(&db, "CREATE INDEX ON docs (x)");
    let created = plan(&db, INDEXED_READ);
    assert_eq!(created.cache_hit, Some(false), "CREATE INDEX moves the key");
    assert!(reads_an_index(&created), "{}", created.to_tree());

    run(&db, INDEXED_READ);
    assert_eq!(plan(&db, INDEXED_READ).cache_hit, Some(true));
    run(&db, "DROP INDEX ON docs (x)");
    let dropped = plan(&db, INDEXED_READ);
    assert_eq!(dropped.cache_hit, Some(false), "DROP INDEX moves the key");
    assert!(!reads_an_index(&dropped), "{}", dropped.to_tree());
}

#[test]
fn an_index_made_through_the_collection_api_moves_the_key_too() {
    let (_dir, db) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    run(&db, INDEXED_READ);
    docs.create_index("x").expect("test: create index");
    let created = plan(&db, INDEXED_READ);
    assert_eq!(created.cache_hit, Some(false), "create_index moves the key");
    assert!(reads_an_index(&created), "{}", created.to_tree());

    run(&db, INDEXED_READ);
    assert!(docs.drop_secondary_index("x"), "test: the index existed");
    let dropped = plan(&db, INDEXED_READ);
    assert_eq!(
        dropped.cache_hit,
        Some(false),
        "drop_secondary_index moves the key"
    );
    assert!(!reads_an_index(&dropped), "{}", dropped.to_tree());

    run(&db, INDEXED_READ);
    docs.create_property_index("Doc", "x")
        .expect("test: property index");
    assert_eq!(plan(&db, INDEXED_READ).cache_hit, Some(false));
    run(&db, INDEXED_READ);
    assert!(docs.drop_index("Doc", "x").expect("test: drop"));
    assert_eq!(plan(&db, INDEXED_READ).cache_hit, Some(false));
}

#[test]
fn a_statement_with_a_subquery_is_never_cached() {
    let (_dir, db) = fixture();
    let cached = || {
        let stats = db.plan_cache().stats();
        stats.l1_size + stats.l2_size
    };
    let written = "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other) LIMIT 3";
    run(&db, written);
    run(&db, written);
    // Neither as written nor as its resolution wrote and ran it.
    assert_eq!(cached(), 0, "a run stores no plan");
    assert_eq!(plan(&db, written).cache_hit, Some(false), "as written");
    let analyzed = db
        .explain_analyze_query(&parse(written), &Params::new())
        .expect("test: analyze");
    assert_eq!(analyzed.plan.cache_hit, Some(false));
    assert_eq!(cached(), 0, "an ANALYZE stores no plan");
    // The control: the same read with no subquery is cached by a run.
    run(&db, INDEXED_READ);
    assert_ne!(cached(), 0, "the control is cached");
}

#[test]
fn a_value_under_a_map_key_named_from_alias_is_part_of_the_key() {
    let (_dir, db) = fixture();
    let fused = |weight: u8| {
        parse(&format!(
            "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $w] \
             USING FUSION 'rrf' (from_alias = {weight}) LIMIT 3"
        ))
    };
    assert_ne!(
        db.build_plan_key(&fused(1)),
        db.build_plan_key(&fused(2)),
        "two fusion parameters are two statements"
    );
    // The name a `FROM` goes by stays out of the key.
    assert_eq!(
        db.build_plan_key(&parse("SELECT * FROM docs AS d WHERE x = 3 LIMIT 3")),
        db.build_plan_key(&parse(INDEXED_READ)),
    );
}
