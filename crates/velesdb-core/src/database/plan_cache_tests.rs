//! The plan key names the collection a `MATCH` reads (issue F14): two
//! `_collection` values are two keys, even for collections whose write and
//! analyze generations are equal, and a `_collection` MATCH has the key of
//! the same MATCH scoped onto that collection by a handle.
//!
//! A plan is cached only under a key that held while it was built.

use std::collections::HashMap;

use super::*;
use crate::collection::write_hooks::pause_after_index_visible;
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};
use crate::velesql::Parser;
use crate::DistanceMetric;

const MATCH: &str = "MATCH (a)-[:R]->(b) RETURN a LIMIT 2";

fn params(collection: &str) -> HashMap<String, serde_json::Value> {
    HashMap::from([(
        crate::velesql::COLLECTION_PARAM.to_string(),
        serde_json::json!(collection),
    )])
}

fn two_fresh_collections() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["left", "right"] {
        db.create_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
    }
    (dir, db)
}

#[test]
fn two_collection_params_are_two_plan_keys() {
    let (_dir, db) = two_fresh_collections();
    let query = Parser::parse(MATCH).expect("test: parse");
    let left = db.plan_key(&query, &params("left"));
    let right = db.plan_key(&query, &params("right"));
    assert_ne!(left, right, "a MATCH on another collection is another plan");
}

#[test]
fn a_collection_param_match_has_the_key_of_its_handle_form() {
    let (_dir, db) = two_fresh_collections();
    let query = Parser::parse(MATCH).expect("test: parse");
    let scoped = db.scope_handle_read("left", &query).expect("test: scope");
    assert_eq!(
        db.plan_key(&query, &params("left")),
        db.plan_key(&scoped, &HashMap::new()),
    );
}

/// An index created while the plan is built moves the key: the plan, built
/// without it, is stored under neither key — the one of a collection with
/// the index would serve it as that collection's plan.
#[test]
fn a_plan_whose_key_moved_while_it_was_built_is_not_cached() {
    let (_dir, db) = two_fresh_collections();
    let read = Parser::parse("SELECT * FROM left WHERE x = 3 LIMIT 3").expect("test: parse");
    let none = HashMap::new();
    let left = db.get_vector_collection("left").expect("test: left");
    db.cache_plan(&read, |read| {
        let plan = crate::velesql::QueryPlan::from_query(read);
        left.create_index("x").expect("test: index");
        plan
    });
    assert!(!db.plan_is_cached(&read, &none), "a plan of the old state");
    let stats = db.plan_cache().stats();
    assert_eq!(stats.l1_size + stats.l2_size, 0, "stored under no key");

    db.populate_plan_cache(&read, &none);
    assert!(db.plan_is_cached(&read, &none), "the control is cached");
    let plan = db.explain_query(&read).expect("test: plan");
    assert_eq!(plan.cache_hit, Some(true));
    assert!(plan.to_tree().contains("IndexLookup"), "{}", plan.to_tree());
}

/// A `CREATE INDEX` whose configuration cannot be saved takes its index back:
/// the plan cached while readers could see the index is not answered after.
#[test]
fn a_plan_cached_with_an_index_that_was_taken_back_is_not_served() {
    let (_dir, db) = two_fresh_collections();
    let db = std::sync::Arc::new(db);
    let read = Parser::parse("SELECT * FROM left WHERE x = 3 LIMIT 3").expect("test: parse");
    let left = db.get_vector_collection("left").expect("test: left");
    {
        let (db, read) = (std::sync::Arc::clone(&db), read.clone());
        let _hook = pause_after_index_visible(move || {
            db.populate_plan_cache(&read, &HashMap::new());
            assert!(db.plan_is_cached(&read, &HashMap::new()), "test: cached");
        });
        let _fault = FaultGuard::inject(AtomicWriteBoundary::Replacement);
        left.create_index("x").expect_err("test: the save fails");
    }

    assert!(!left.has_secondary_index("x"), "test: taken back");
    assert!(!db.plan_is_cached(&read, &HashMap::new()));
    let plan = db.explain_query(&read).expect("test: plan");
    assert!(
        !plan.to_tree().contains("IndexLookup"),
        "{}",
        plan.to_tree()
    );
}
