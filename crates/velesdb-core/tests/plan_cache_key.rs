//! One read, one plan: the compiled plan cache keys a plan by what the plan
//! depends on — the statement as the planner reads it, on the collection it
//! reads — and nothing else.
//!
//! - A top-level `MATCH` names its collection through the `_collection`
//!   parameter. That collection is the one planned, on its own statistics,
//!   whether the target comes from the parameter or from a handle's scope.
//! - A parameter that picks no collection is no part of a plan (a plan binds
//!   none), so it never costs a cached plan its hit.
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
