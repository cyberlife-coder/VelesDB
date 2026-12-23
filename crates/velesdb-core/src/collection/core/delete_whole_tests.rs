//! A delete is whole, in memory and after a reopen. When its first store —
//! the vector store, or the payload store where no id has a vector —
//! refuses the removal, or the edge WAL refuses the cascade, nothing of the
//! delete is applied and nothing of it is durable: the node keeps its
//! edges, the row its payload, and the next open replays none of it. Once
//! the first store removed the rows, the edges go with them, in memory and
//! after a reopen: a node is gone exactly when its edges are. One test per
//! point that can refuse the delete.

use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::{PayloadStorage, PAYLOAD_LOG, VECTOR_LOG};
use crate::DistanceMetric;

const EDGE_WAL: &str = "Edge WAL";

/// A graph with the stored nodes 1, 2 and 3, and the edge 1 → 2.
fn graph(path: &Path) -> Collection {
    let graph = Collection::create_graph_collection(
        path.to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in 1..=3 {
        graph
            .store_node_payload(id, &serde_json::json!({ "n": id }))
            .expect("test: node");
    }
    graph.add_edge(edge(1, 1, 2)).expect("test: edge");
    graph
}

/// A vector collection with the rows 1, 2 and 3, and the edge 1 → 2.
fn vectors(path: &Path) -> Collection {
    let collection =
        Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create");
    let rows = (1..=3u64).map(|id| {
        Point::new(
            id,
            vec![0.1, 0.2, 0.3, 0.4],
            Some(serde_json::json!({ "n": id })),
        )
    });
    collection.upsert(rows).expect("test: rows");
    collection.add_edge(edge(1, 1, 2)).expect("test: edge");
    collection
}

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

fn edge_ids(collection: &Collection) -> Vec<u64> {
    let mut ids: Vec<u64> = collection
        .get_all_edges()
        .iter()
        .map(GraphEdge::id)
        .collect();
    ids.sort_unstable();
    ids
}

/// Node 1, its payload and its edge, as they were.
fn assert_untouched(collection: &Collection, when: &str) {
    assert!(
        collection.all_ids().contains(&1),
        "{when}: the node is kept"
    );
    let payload = collection
        .storage
        .payload_storage
        .read()
        .retrieve(1)
        .expect("test: read the payload");
    assert_eq!(
        payload,
        Some(serde_json::json!({ "n": 1 })),
        "{when}: with its payload"
    );
    assert_eq!(edge_ids(collection), vec![1], "{when}: and its edge");
}

/// Deletes node 1 of the collection `make` builds in a new directory with
/// `fault` armed: the delete fails, and nothing of it is applied, then or
/// after a reopen.
fn assert_refused_whole<F>(make: fn(&Path) -> Collection, fault: impl FnOnce() -> F) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = make(dir.path());
    let generation = collection.write_generation();

    let armed = fault();
    collection.delete(&[1]).expect_err("the delete is refused");
    drop(armed);

    assert_untouched(&collection, "in memory");
    assert_eq!(collection.write_generation(), generation, "nothing moved");
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_untouched(&reopened, "after a reopen");
}

#[test]
fn a_graph_delete_whose_payload_flush_fails_is_refused_whole() {
    assert_refused_whole(graph, || fault::fail_next_flush_after(PAYLOAD_LOG, 0));
}

#[test]
fn a_graph_delete_whose_payload_append_tears_is_refused_whole() {
    assert_refused_whole(graph, || fault::fail_next_write(PAYLOAD_LOG));
}

#[test]
fn a_graph_delete_whose_edge_cascade_fsync_fails_is_refused_whole() {
    assert_refused_whole(graph, || fault::fail_next_fsync(EDGE_WAL));
}

#[test]
fn a_graph_delete_whose_edge_cascade_flush_tears_is_refused_whole() {
    assert_refused_whole(graph, || fault::fail_next_flush_after(EDGE_WAL, 5));
}

#[test]
fn a_vector_delete_whose_vector_store_fails_is_refused_whole() {
    assert_refused_whole(vectors, || fault::fail_next_flush_after(VECTOR_LOG, 0));
}

#[test]
fn a_vector_delete_whose_edge_cascade_fsync_fails_is_refused_whole() {
    assert_refused_whole(vectors, || fault::fail_next_fsync(EDGE_WAL));
}

/// The vector store removed the row, then the payload store failed: the
/// delete runs to its end and returns the error. The row is gone, and its
/// edge with it — in memory and after a reopen, never one without the
/// other.
#[test]
fn a_vector_delete_whose_payload_store_fails_after_the_row_takes_the_edges_too() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());

    let flush = fault::fail_next_flush_after(PAYLOAD_LOG, 0);
    collection
        .delete(&[1])
        .expect_err("the payload store failed");
    drop(flush);

    assert!(!collection.all_ids().contains(&1), "the row is gone");
    assert_eq!(edge_ids(&collection), Vec::<u64>::new(), "and its edge");
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert!(!reopened.all_ids().contains(&1), "the row stays gone");
    assert_eq!(
        edge_ids(&reopened),
        Vec::<u64>::new(),
        "and so does its edge"
    );
}
