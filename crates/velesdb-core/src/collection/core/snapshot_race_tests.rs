//! A delete's edge cascade and a write that lands while a full build
//! (`build_read_snapshot`) reads the shards: the cascade never decides on a
//! snapshot, it reads the edges from the shards, under the edge lock.

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::DistanceMetric;

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

/// The delete of either end of an edge a full build's snapshots lack
/// removes the edge with the node: no edge is left without its node, in
/// memory or after a reopen.
#[test]
fn a_delete_removes_the_edges_a_racing_snapshot_lacks() {
    for deleted in [5, 6] {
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
        let mut added = false;
        graph
            .graph
            .edge_store
            .build_read_snapshot_observed(|shard| {
                // Node `n` is in shard `n`: both ends' shards are read by now.
                if shard == 6 {
                    added = true;
                    graph.add_edge(edge(2, 5, 6)).expect("test: edge 2");
                }
            });
        assert!(added, "control: the edge landed during the build");
        assert!(
            !graph.graph.edge_store.has_read_snapshot(),
            "and the snapshots lack it"
        );

        graph.delete(&[deleted]).expect("test: delete");

        let dangling = |c: &Collection| {
            c.get_all_edges()
                .iter()
                .filter(|e| e.source() == deleted || e.target() == deleted)
                .count()
        };
        assert_eq!(dangling(&graph), 0, "the node's edges go with it");
        drop(graph);
        let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
        assert_eq!(dangling(&reopened), 0, "and stay gone");
    }
}
