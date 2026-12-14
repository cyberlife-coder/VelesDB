//! The collection's breadth-first traversal while the edge store's CSR
//! snapshot is being rebuilt: it reads the shards, not the snapshot the
//! rebuild is replacing.

use std::sync::Arc;

use crate::collection::graph::csr_hooks::{run_once_at, At};
use crate::collection::graph::{GraphEdge, GraphSchema, TraversalConfig};
use crate::collection::types::Collection;
use crate::DistanceMetric;

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

#[test]
fn a_traversal_during_a_rebuild_finds_an_edge_the_old_snapshot_lacks() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Arc::new(
        Collection::create_graph_collection(
            dir.path().to_path_buf(),
            "kg",
            GraphSchema::schemaless(),
            None,
            DistanceMetric::Cosine,
        )
        .expect("test: graph"),
    );
    for id in 1..=3 {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph.add_edge(edge(1, 1, 2)).expect("test: add");
    graph.graph.edge_store.build_read_snapshot();
    graph.add_edge(edge(2, 2, 3)).expect("test: add");
    let found = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let (traversing, keep) = (Arc::clone(&graph), Arc::clone(&found));
    let _hook = run_once_at(At::Starting, move || {
        let config = TraversalConfig::with_range(1, 3);
        *keep.lock() = traversing
            .traverse_bfs_config(1, &config)
            .iter()
            .map(|reached| reached.target_id)
            .collect();
    });

    drop(graph.graph.edge_store.get_csr_snapshot());

    let mut found = found.lock().clone();
    found.sort_unstable();
    assert_eq!(
        found,
        vec![2, 3],
        "the edge 2 -> 3 was added before the rebuild began"
    );
}
