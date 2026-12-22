//! A statement naming a collection that does not exist answers `VELES-002`
//! when it runs, as its `EXPLAIN` does (`Query::ensure_reads_exist`), on
//! every entry point — even a `MATCH` that also names no target, whose own
//! refusal is `VELES-010`.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DatabaseObserver, DistanceMetric, Error, Point};

type Params = HashMap<String, serde_json::Value>;

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: create");
    db.get_vector_collection("docs")
        .expect("test: docs")
        .upsert([Point::new(1, vec![1.0, 0.0], Some(json!({ "x": 1 })))])
        .expect("test: upsert");
    (dir, db)
}

/// The code each entry point refuses `sql` with: run, routed, explained,
/// analyzed.
fn codes(db: &Database, sql: &str, params: &Params) -> [String; 4] {
    let query = Parser::parse(sql).expect("test: parse");
    let run = if query.is_aggregation() {
        db.execute_aggregate(&query, params).map(drop)
    } else {
        db.execute_query(&query, params).map(drop)
    };
    let routed = db.execute_statement(&query, params).map(drop);
    let explained = db.explain_query_with_params(&query, params).map(drop);
    let analyzed = db.explain_analyze_query(&query, params).map(drop);
    [run, routed, explained, analyzed].map(|r| r.expect_err(sql).code().to_string())
}

#[test]
fn a_missing_collection_is_the_answer_on_every_entry_point() {
    let (_dir, db) = fixture();
    for sql in [
        "MATCH (a)-[:R]->(b@nowhere) RETURN a",
        "MATCH (a@docs)-[:R]->(b@nowhere) RETURN a",
        "SELECT * FROM docs JOIN nowhere ON docs.id = nowhere.id",
        "SELECT * FROM docs UNION SELECT * FROM nowhere",
        "SELECT COUNT(*) FROM docs JOIN nowhere ON docs.id = nowhere.id",
        "SELECT COUNT(*) FROM nowhere",
        "SELECT EDGES FROM nowhere",
    ] {
        assert_eq!(codes(&db, sql, &Params::new()), ["VELES-002"; 4], "{sql}");
    }
    let targeted = Params::from([("_collection".to_string(), json!("docs"))]);
    let annotated = "MATCH (a)-[:R]->(b@nowhere) RETURN a";
    assert_eq!(codes(&db, annotated, &targeted), ["VELES-002"; 4]);
}

/// The control: with every named collection there, the missing target is the
/// run's refusal.
#[test]
fn a_match_without_a_target_is_still_refused_for_it() {
    let (_dir, db) = fixture();
    let query = Parser::parse("MATCH (a)-[:R]->(b@docs) RETURN a").expect("test: parse");
    let refused = db.execute_query(&query, &Params::new());
    assert_eq!(refused.expect_err("test: refused").code(), "VELES-010");
}

/// Refuses every write, whatever it reads.
struct NoWrites;

impl DatabaseObserver for NoWrites {
    fn on_dml_mutation_request(&self, _: &str, _: &str) -> velesdb_core::Result<()> {
        Err(Error::AccessDenied("writes denied".into()))
    }
}

/// A write's own target is looked up after the write gate: a caller refused
/// the write is not told whether the collection exists.
#[test]
fn a_refused_write_does_not_tell_whether_its_target_exists() {
    let writes = [
        "UPDATE nowhere SET x = 1 WHERE x = 2",
        "DELETE FROM nowhere WHERE x = 2",
        "DELETE EDGE 1 FROM nowhere",
    ];
    let code = |db: &Database, sql: &str| {
        let query = Parser::parse(sql).expect("test: parse");
        let refused = db.execute_query(&query, &Params::new()).expect_err(sql);
        refused.code().to_string()
    };
    let dir = tempfile::tempdir().expect("test: tempdir");
    let vetoed = Database::open_with_observer(dir.path(), Arc::new(NoWrites)).expect("test: open");
    let (_dir, open) = fixture();
    for sql in writes {
        assert_eq!(code(&vetoed, sql), "VELES-037", "{sql}");
        assert_eq!(code(&open, sql), "VELES-002", "{sql}");
    }
}
