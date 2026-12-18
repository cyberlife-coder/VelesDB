//! What a delete tells a caller the read gate denies.
//!
//! The read gate (`DatabaseObserver::on_query_request`) decides reads; a
//! write asks `on_dml_mutation_request`. Under an observer that denies every
//! read and allows every write, core's deletes answer as follows, and the
//! WASM surface answers the same way (`docs/guides/WASM_VELESQL.md`):
//!
//! - a collection's `delete_counted` reports how many of the ids existed;
//! - `DELETE EDGE` reports whether the edge existed (`deleted`);
//! - `VelesQL` `DELETE` returns no row, whether or not the point existed.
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
fn delete_edge_reports_whether_the_edge_existed() {
    let (_dir, db) = fixture();
    let deleted = |sql| {
        let rows = run(&db, sql).expect("test: delete edge");
        rows[0].point.payload.as_ref().expect("test: payload")["deleted"].clone()
    };
    assert_eq!(deleted("DELETE EDGE 100 FROM docs"), json!(true));
    assert_eq!(deleted("DELETE EDGE 100 FROM docs"), json!(false));
}

#[test]
fn a_velesql_delete_returns_no_row_either_way() {
    let (_dir, db) = fixture();
    let present = run(&db, "DELETE FROM docs WHERE id = 2").expect("test: delete");
    let absent = run(&db, "DELETE FROM docs WHERE id = 2").expect("test: delete");
    assert!(present.is_empty() && absent.is_empty());
}
