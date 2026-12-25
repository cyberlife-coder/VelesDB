//! What a `TRUNCATE` that fails part-way tells a caller whose reads are
//! refused: that the collection is not empty, never how many edges it holds
//! nor which one failed. A collection deleted meanwhile is said to be, to
//! every caller: the refusal counts nothing.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::open_hooks::{run_once_at, At};
use crate::velesql::Parser;
use crate::{
    AccessDecision, Database, DatabaseObserver, Error, GraphEdge, GraphSchema, QueryAccessContext,
};

/// Allows every write, and every read when it holds `true`.
struct Reads(bool);

impl DatabaseObserver for Reads {
    fn on_query_request(&self, _: &QueryAccessContext) -> crate::Result<AccessDecision> {
        Ok(if self.0 {
            AccessDecision::Allow
        } else {
            AccessDecision::Deny(Error::AccessDenied("reads denied".into()))
        })
    }
}

/// The message of a `TRUNCATE` whose edge removals all fail.
fn failed_truncate(readable: bool) -> String {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let observer = Arc::new(Reads(readable));
    let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
    db.create_graph_collection("kg", GraphSchema::schemaless())
        .expect("test: create");
    let kg = db.get_graph_collection("kg").expect("test: kg");
    for id in [10, 20] {
        kg.upsert_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    kg.add_edge(GraphEdge::new(7341, 10, 20, "A").expect("test: edge"))
        .expect("test: add edge");
    kg.break_edge_wal_for_test().expect("test: break the WAL");
    let truncate = Parser::parse("TRUNCATE kg").expect("test: parse");
    let failed = db.execute_query(&truncate, &HashMap::new());
    failed.expect_err("test: a failed truncate").to_string()
}

#[test]
fn a_failed_graph_truncate_withholds_its_counts_from_a_denied_caller() {
    let denied = failed_truncate(false);
    assert!(denied.contains("the collection is NOT empty"), "{denied}");
    assert!(denied.contains("the counts are withheld"), "{denied}");
    for read in ["edge 7341", "of 1 edges", "removed 0"] {
        assert!(!denied.contains(read), "told {read:?}: {denied}");
    }
}

#[test]
fn a_failed_graph_truncate_names_its_counts_to_a_caller_who_may_read() {
    let allowed = failed_truncate(true);
    assert!(allowed.contains("removed 0 of 1 edges"), "{allowed}");
    assert!(allowed.contains("failed on edge 7341"), "{allowed}");
}

/// The delete is committed, and the name still answers its handle: every
/// write through it is refused as one to a dropped collection
/// (`VELES-040`), and there is no collection that could be "NOT empty".
#[test]
fn a_graph_truncate_racing_its_delete_says_the_collection_was_dropped() {
    for readable in [true, false] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let observer = Arc::new(Reads(readable));
        let db = Database::open_with_observer(dir.path(), observer).expect("test: open");
        let db = Arc::new(db);
        db.create_graph_collection("kg", GraphSchema::schemaless())
            .expect("test: create");
        let raced = Arc::new(std::sync::Mutex::new(None));
        let (other, refused) = (Arc::clone(&db), Arc::clone(&raced));
        let _armed = run_once_at(At::Unregistering, move || {
            let truncate = Parser::parse("TRUNCATE kg").expect("test: parse");
            let answer = other.execute_query(&truncate, &HashMap::new());
            *refused.lock().expect("test: lock") = Some(answer);
        });

        db.delete_collection("kg").expect("test: the delete");

        let answer = raced.lock().expect("test: lock").take();
        let error = answer
            .expect("test: the race ran")
            .expect_err("test: nothing to truncate");
        assert!(
            matches!(error, Error::CollectionDropped(_)),
            "readable {readable}: {error}"
        );
    }
}
