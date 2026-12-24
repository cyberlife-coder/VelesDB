//! One read, one plan: the compiled plan cache keys a plan by what the plan
//! depends on — the statement as the planner reads it, on the collection it
//! reads — and nothing else.
//!
//! - A top-level `MATCH` names its collection through the `_collection`
//!   parameter. That collection is the one planned, on its own statistics,
//!   whether the target comes from the parameter or from a handle's scope.
//! - A parameter that picks no collection is no part of a plan (a plan binds
//!   none), so it never costs a cached plan its hit.
//! - A collection handle reads a statement scoped onto its collection
//!   (`Database::scope_handle_read`), keeping the name its `FROM` was written
//!   with as an alias; the plan never reads that alias, so the handle's read
//!   and the same read through the database are one plan.
//! - A SELECT run fills the cache and `EXPLAIN` reads it; a run counts no
//!   lookup, and a MATCH or an aggregation run stores none.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::{Parser, Query};
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

type Params = HashMap<String, Value>;

/// A start-node similarity with a `LIMIT`: the planner seeds the walk by a
/// vector search whose depth reads the graph's shape (`VectorFirst`).
const SEEDED_MATCH: &str =
    "MATCH (a)-[:R0]->(b) WHERE similarity(a.vector, $v) > 0.5 RETURN a LIMIT 2";

/// `docs`, `dense` and `sparse`: points 1..6, `x = id`. `dense` has an edge
/// out of every point under four labels; `docs` and `sparse` have none.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "dense", "sparse"] {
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
    let dense = db.get_vector_collection("dense").expect("test: dense");
    for id in 1..=6_u64 {
        let edge =
            GraphEdge::new(100 + id, id, id % 6 + 1, &format!("R{}", id % 4)).expect("test: edge");
        dense.add_edge(edge).expect("test: add edge");
    }
    (dir, db)
}

fn parse(sql: &str) -> Query {
    Parser::parse(sql).expect("test: parse")
}

fn params(collection: Option<&str>) -> Params {
    let mut params = Params::new();
    params.insert("v".to_string(), json!([1.0, 0.1, 0.0, 0.0]));
    if let Some(name) = collection {
        params.insert("_collection".to_string(), json!(name));
    }
    params
}

#[test]
fn a_match_is_planned_on_the_statistics_of_the_collection_it_reads() {
    let (_dir, db) = fixture();
    let statement = parse(SEEDED_MATCH);
    let plan_on = |name| {
        db.explain_query_with_params(&statement, &params(Some(name)))
            .expect("test: plan")
    };
    let (dense, sparse) = (plan_on("dense"), plan_on("sparse"));
    let scoped = db
        .scope_handle_read("dense", &statement)
        .expect("test: scope");
    let handle_form = db
        .explain_query_with_params(&scoped, &params(None))
        .expect("test: plan");
    assert_eq!(
        dense.to_tree(),
        handle_form.to_tree(),
        "the target the parameter names is the one planned, as a handle plans it"
    );
    assert_ne!(
        dense.to_tree(),
        sparse.to_tree(),
        "two collections of different shapes are two plans"
    );
}

#[test]
fn a_parameter_that_picks_no_collection_keeps_the_cached_plan() {
    let (_dir, db) = fixture();
    let statement = parse("SELECT * FROM docs WHERE vector NEAR $v AND x > 2 LIMIT 3");
    db.execute_query(&statement, &params(None))
        .expect("test: execute");
    let mut other = params(None);
    other.insert("v".to_string(), json!([0.0, 1.0, 0.0, 0.0]));
    let plan = db
        .explain_query_with_params(&statement, &other)
        .expect("test: plan");
    assert_eq!(
        plan.cache_hit,
        Some(true),
        "the vector is bound, not planned"
    );
}

#[test]
fn a_handle_read_compiles_the_plan_the_database_read_reuses() {
    let (_dir, db) = fixture();
    db.execute_handle_read(
        "docs",
        &parse("SELECT * FROM vectors WHERE x > 2 LIMIT 3"),
        &Params::new(),
    )
    .expect("test: handle read");
    let plan = db
        .explain_query(&parse("SELECT * FROM docs WHERE x > 2 LIMIT 3"))
        .expect("test: plan");
    assert_eq!(plan.cache_hit, Some(true), "one read, one cached plan");
}

#[test]
fn the_database_read_compiles_the_plan_a_handle_read_reuses() {
    let (_dir, db) = fixture();
    db.execute_query(
        &parse("SELECT * FROM docs WHERE x > 2 LIMIT 3"),
        &Params::new(),
    )
    .expect("test: execute");
    let handle_form = parse("SELECT * FROM vectors WHERE x > 2 LIMIT 3");
    let scoped = db
        .scope_handle_read("docs", &handle_form)
        .expect("test: scope");
    let plan = db.explain_query(&scoped).expect("test: plan");
    assert_eq!(plan.cache_hit, Some(true), "one read, one cached plan");
}

/// A column the FROM side's name qualifies is the row's own column, so the two
/// spellings are one read and one plan. A qualifier naming nothing is a
/// payload path: another column, another plan.
#[test]
fn a_qualified_column_is_the_plan_of_the_column_it_names() {
    for (written, hit) in [("vectors.x", true), ("zz.x", false)] {
        let (_dir, db) = fixture();
        let sql = format!("SELECT * FROM vectors WHERE {written} > 2 LIMIT 3");
        db.execute_handle_read("docs", &parse(&sql), &Params::new())
            .expect("test: handle read");
        let plan = db
            .explain_query(&parse("SELECT * FROM docs WHERE x > 2 LIMIT 3"))
            .expect("test: plan");
        assert_eq!(plan.cache_hit, Some(hit), "{written}");
    }
}

/// What `docs/guides/CORE_QUERY_PLAN_CACHE.md` states: a SELECT run fills
/// the cache and counts nothing; `EXPLAIN` reads it, counts its lookup and
/// caches nothing; `plan_reuse_count` counts the `EXPLAIN` lookups that found
/// the plan.
#[test]
fn a_select_run_fills_the_cache_and_explain_reads_it() {
    let (_dir, db) = fixture();
    let statement = parse("SELECT * FROM docs WHERE x > 2 LIMIT 3");
    let explain = || db.explain_query(&statement).expect("test: plan");
    let metrics = db.plan_cache().metrics();
    assert_eq!(explain().cache_hit, Some(false));
    assert_eq!(explain().cache_hit, Some(false), "EXPLAIN caches nothing");
    let lookups = (metrics.hits(), metrics.misses());
    for _ in 0..2 {
        db.execute_query(&statement, &Params::new())
            .expect("test: execute");
    }
    assert_eq!(
        (metrics.hits(), metrics.misses()),
        lookups,
        "a run counts no lookup"
    );
    let first = explain();
    assert_eq!(
        (first.cache_hit, first.plan_reuse_count),
        (Some(true), Some(1))
    );
    assert_eq!(explain().plan_reuse_count, Some(2));
    assert_eq!(metrics.hits(), lookups.0 + 2);
}

#[test]
fn explain_analyze_runs_the_select_and_so_caches_its_plan() {
    let (_dir, db) = fixture();
    let statement = parse("SELECT * FROM docs WHERE x > 2 LIMIT 3");
    db.explain_analyze_query(&statement, &Params::new())
        .expect("test: analyze");
    let plan = db.explain_query(&statement).expect("test: plan");
    assert_eq!(plan.cache_hit, Some(true));
}

#[test]
fn a_match_or_an_aggregation_run_caches_no_plan() {
    let (_dir, db) = fixture();
    let walk = parse("MATCH (a)-[:R0]->(b) RETURN a LIMIT 2");
    db.execute_query(&walk, &params(Some("dense")))
        .expect("test: match");
    let plan = db
        .explain_query_with_params(&walk, &params(Some("dense")))
        .expect("test: plan");
    assert_eq!(plan.cache_hit, Some(false), "a MATCH run caches nothing");
    let count = parse("SELECT COUNT(*) FROM docs");
    db.execute_aggregate(&count, &Params::new())
        .expect("test: aggregate");
    let plan = db.explain_query(&count).expect("test: plan");
    assert_eq!(plan.cache_hit, Some(false), "an aggregation caches nothing");
}
