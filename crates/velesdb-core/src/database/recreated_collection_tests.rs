//! What a create leaves when it fails, and what a name is once its
//! collection is deleted.

use super::Database;
use crate::distance::DistanceMetric;

/// A create that fails after it made the collection's directory removes
/// the directory it left empty: the name is free, not taken by nothing.
#[test]
fn a_create_that_fails_leaves_no_directory() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");

    let failed = db.create_vector_collection("docs", 0, DistanceMetric::Cosine);

    assert!(failed.is_err(), "test: a dimension of zero is refused");
    assert!(!dir.path().join("docs").exists());
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("the name is free");
}

/// A collection deleted and created again is a new one, in the registry
/// and on disk, in this process and the next.
#[test]
fn a_collection_created_again_after_a_delete_is_a_new_one() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: collection");
    db.delete_collection("docs").expect("test: delete");

    db.create_metadata_collection("docs")
        .expect("the name is free");

    assert!(db.get_metadata_collection("docs").is_some());
    assert!(db.get_vector_collection("docs").is_none());
    drop(db);
    let reopened = Database::open(dir.path()).expect("test: reopen");
    assert!(reopened.get_metadata_collection("docs").is_some());
}

/// A graph and the nodes 1 and 2, by a handle `db` gives.
fn graph_with_two_nodes(db: &Database) -> crate::collection::GraphCollection {
    db.create_graph_collection("kg", crate::collection::GraphSchema::schemaless())
        .expect("test: graph");
    let graph = db.get_graph_collection("kg").expect("test: graph");
    for id in [1, 2] {
        graph
            .upsert_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
}

fn edge(id: u64) -> crate::collection::graph::GraphEdge {
    crate::collection::graph::GraphEdge::new(id, 1, 2, "R").expect("test: edge")
}

fn bytes(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

/// A handle on a collection kept across its delete and a create of the
/// same name writes nothing: its edge, and its flush, are refused, naming
/// why, and the new collection's files are as the create left them. It
/// used to append its edge to the WAL of the directory, which is the new
/// collection's, and the new collection read it back after a reopen.
#[test]
fn a_handle_kept_across_a_delete_and_a_create_writes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let old = graph_with_two_nodes(&db);
    old.add_edge(edge(1)).expect("test: edge 1");
    db.delete_collection("kg").expect("test: delete");
    let new = graph_with_two_nodes(&db);
    let wal = dir.path().join("kg").join("edges.wal");
    let config = dir.path().join("kg").join("config.json");
    let (wal_before, config_before) = (bytes(&wal), bytes(&config));

    let refused = old
        .add_edge(edge(2))
        .expect_err("the handle's collection is gone");
    assert_eq!(refused.code(), "VELES-040", "{refused}");
    assert!(
        refused.to_string().contains("'kg' was dropped"),
        "{refused}"
    );
    assert!(refused.is_caller_error(), "a stale handle is the caller's");
    let refused = old.flush().expect_err("its flush too");
    assert_eq!(refused.code(), "VELES-040", "{refused}");

    assert_eq!(
        bytes(&wal),
        wal_before,
        "the new collection's WAL is untouched"
    );
    assert_eq!(bytes(&config), config_before, "and its config");
    new.add_edge(edge(3))
        .expect("the new collection takes edges");
    drop((old, new, db));
    let reopened = Database::open(dir.path()).expect("test: reopen");
    let graph = reopened.get_graph_collection("kg").expect("test: graph");
    let ids: Vec<u64> = graph
        .get_edges(None)
        .iter()
        .map(crate::collection::graph::GraphEdge::id)
        .collect();
    assert_eq!(ids, vec![3], "only the new collection's edge");
}

/// What a fault left unsettled in a WAL of a deleted collection is freed
/// with it: the process keeps no appender of the directory.
#[test]
fn a_delete_frees_what_its_wals_left_unsettled() {
    use crate::index::wal_framing::fault;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let graph = graph_with_two_nodes(&db);
    let rollbacks = fault::fail_rollbacks("Edge WAL");
    let fsync = fault::fail_next_fsync("Edge WAL");
    graph
        .add_edge(edge(1))
        .expect_err("test: the append failed");
    drop((fsync, rollbacks));
    let kg = std::fs::canonicalize(dir.path().join("kg")).expect("test: dir");
    assert!(
        crate::index::wal_appender::registered(&kg) > 0,
        "test: registered"
    );
    drop(graph);

    db.delete_collection("kg").expect("test: delete");

    assert_eq!(crate::index::wal_appender::registered(&kg), 0, "freed");
}
