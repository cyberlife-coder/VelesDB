//! What a delete tells a caller the read gate denies.
//!
//! The read gate (`DatabaseObserver::on_query_request`) decides reads; a
//! write asks `on_dml_mutation_request`. Under an observer that denies every
//! read and allows every write:
//!
//! - a collection's own `delete_counted`, which passes no gate, reports how
//!   many of the ids existed;
//! - a `VelesQL` `DELETE` or `DELETE EDGE` selects what it removes, a read of
//!   its target: it is refused with the observer's error, whether or not the
//!   point or edge exists, and removes nothing.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, Database, DatabaseObserver, DistanceMetric, Error, GraphEdge, Point,
    QueryAccessContext,
};

/// Denies every read, allows every write (the default write hook).
struct DenyReads;

impl DatabaseObserver for DenyReads {
    fn on_query_request(&self, _ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        Ok(AccessDecision::Deny(Error::Query("reads denied".into())))
    }
}

/// `docs`: points 1..4, an edge 100 from 1 to 2.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), Arc::new(DenyReads)).expect("test: open");
    db.create_vector_collection("docs", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.upsert((1..=4_u64).map(|id| Point::new(id, vec![1.0, 0.0, 0.0, 0.0], Some(json!({})))))
        .expect("test: upsert");
    docs.add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
        .expect("test: add edge");
    (dir, db)
}

fn run(db: &Database, sql: &str) -> velesdb_core::Result<Vec<velesdb_core::SearchResult>> {
    db.execute_query(&Parser::parse(sql).expect("test: parse"), &HashMap::new())
}

#[test]
fn the_reads_are_denied() {
    let (_dir, db) = fixture();
    assert!(run(&db, "SELECT * FROM docs LIMIT 1").is_err());
}

#[test]
fn a_counted_delete_reports_which_ids_existed() {
    let (_dir, db) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    assert_eq!(docs.delete_counted(&[1, 9]).expect("test: delete"), 1);
    assert_eq!(docs.delete_counted(&[1]).expect("test: delete"), 0);
}

#[test]
fn a_velesql_delete_is_refused_alike_whether_or_not_its_target_exists() {
    let (_dir, db) = fixture();
    let refusal = |sql: &str| run(&db, sql).expect_err(sql).to_string();
    let denied = refusal("SELECT * FROM docs LIMIT 1");
    for sql in [
        "DELETE FROM docs WHERE id = 2",
        "DELETE FROM docs WHERE id = 99",
        "DELETE EDGE 100 FROM docs",
        "DELETE EDGE 999 FROM docs",
    ] {
        assert_eq!(refusal(sql), denied, "{sql}");
    }
    let docs = db.get_vector_collection("docs").expect("test: docs");
    assert!(
        docs.get(&[2]).expect("test: read")[0].is_some(),
        "the point stays"
    );
    assert!(docs.edge_exists(100), "the edge stays");
}
