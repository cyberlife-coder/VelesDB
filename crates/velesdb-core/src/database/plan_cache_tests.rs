//! The plan key names the collection a `MATCH` reads (issue F14): two
//! `_collection` values are two keys, even for collections whose write and
//! analyze generations are equal, and a `_collection` MATCH has the key of
//! the same MATCH scoped onto that collection by a handle.

use std::collections::HashMap;

use super::*;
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
