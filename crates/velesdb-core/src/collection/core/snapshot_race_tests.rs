//! The clustered neighbour snapshot and a write that lands while a full
//! rebuild (`build_read_snapshot`) reads the shards: the snapshot it
//! installs lacks the write, and is never taken for current — the readers
//! read the shards (`SnapshotValidity`). The delete's cascade never decides
//! on a snapshot: it reads the edges from the shards, under the edge lock.

use std::sync::Arc;

use crate::collection::graph::csr_hooks::{run_once_at, At};
use crate::collection::graph::{ConcurrentEdgeStore, GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::DistanceMetric;

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

/// PROBE_D, made deterministic: the edge `5 -> 6` is added after the full
/// rebuild read the shards, before it installs its snapshot.
#[test]
fn an_edge_added_while_a_full_rebuild_reads_is_read_back_at_once() {
    let store = Arc::new(ConcurrentEdgeStore::new());
    store.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    store.build_read_snapshot();
    let racing = Arc::clone(&store);
    let _hook = run_once_at(At::ClusteredRead, move || {
        racing.add_edge(edge(2, 5, 6)).expect("test: edge 2");
    });

    store.build_read_snapshot();

    assert_eq!(store.outgoing_degree(5), 1, "the degree counts the edge");
    assert_eq!(store.get_neighbors(5), vec![6], "the neighbours hold it");
    assert_eq!(store.with_neighbors(5, <[u64]>::to_vec), vec![6]);
    assert!(
        !store.has_read_snapshot(),
        "the snapshot that lacks it is no current one"
    );
    store.build_read_snapshot();
    assert!(store.has_read_snapshot(), "the next full rebuild is");
    assert_eq!(store.outgoing_degree(5), 1);
}

/// The delete of a node whose edge a full rebuild's snapshot lacks
/// removes the edge with the node: no edge is left without its node, in
/// memory or after a reopen.
#[test]
fn a_delete_removes_the_edges_a_racing_snapshot_lacks() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        dir.path().to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in [1, 2, 5, 6] {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    graph.graph.edge_store.build_read_snapshot();
    let racing = graph.clone();
    let _hook = run_once_at(At::ClusteredRead, move || {
        racing.add_edge(edge(2, 5, 6)).expect("test: edge 2");
    });
    graph.graph.edge_store.build_read_snapshot();

    graph.delete(&[5]).expect("test: delete");

    let dangling = |c: &Collection| {
        c.get_all_edges()
            .iter()
            .filter(|e| e.source() == 5 || e.target() == 5)
            .count()
    };
    assert_eq!(dangling(&graph), 0, "the node's edge goes with it");
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(dangling(&reopened), 0, "and stays gone");
}
