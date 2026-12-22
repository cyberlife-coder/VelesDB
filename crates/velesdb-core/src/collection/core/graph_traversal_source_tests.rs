//! Tests for where a collection's traversals read their edges: the shards
//! while few writes are pending, the CSR snapshot otherwise.

use crate::collection::graph::{GraphEdge, TraversalConfig, TraversalResult};
use crate::collection::types::Collection;
use crate::DistanceMetric;
use tempfile::TempDir;

/// Traversal config reaching `1..=max_depth` hops along `rel_types` (every
/// label when `None`), returning at most `limit` results.
fn hops(max_depth: u32, rel_types: Option<&[&str]>, limit: usize) -> TraversalConfig {
    let labels = rel_types.unwrap_or_default().iter();
    TraversalConfig::with_range(1, max_depth)
        .with_limit(limit)
        .with_rel_types(labels.map(|t| (*t).to_string()).collect())
}

/// A collection holding `1 -> 2 -> ... -> n` ("NEXT"), an edge back
/// from every node to 1 ("BACK") and one two nodes ahead ("SKIP").
fn chain_collection(n: u64) -> (Collection, TempDir) {
    let temp = TempDir::new().expect("test: temp dir");
    let collection = Collection::create(temp.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create collection");
    for k in 1..n {
        for (id, target, label) in [
            (3 * k, k + 1, "NEXT"),
            (3 * k + 1, 1, "BACK"),
            (3 * k + 2, (k + 2).min(n), "SKIP"),
        ] {
            add_edge(&collection, id, k, target, label);
        }
    }
    (collection, temp)
}

/// Stores both end nodes, then the edge.
fn add_edge(collection: &Collection, id: u64, source: u64, target: u64, label: &str) {
    for node in [source, target] {
        collection
            .store_node_payload(node, &serde_json::json!({}))
            .expect("test: store node");
    }
    let edge = GraphEdge::new(id, source, target, label).expect("test: valid edge");
    collection.add_edge(edge).expect("test: add edge");
}

/// `(node, depth, path)` of every result of `traverse` from node 1, in
/// order, under several depths and label filters and a limit of 7.
fn answers(
    collection: &Collection,
    traverse: impl Fn(&Collection, u64, &TraversalConfig) -> Vec<TraversalResult>,
) -> Vec<Vec<(u64, u32, Vec<u64>)>> {
    let labels: [Option<&[&str]>; 4] = [
        None,
        Some(&["NEXT"]),
        Some(&["SKIP", "BACK"]),
        Some(&["NONE"]),
    ];
    labels
        .iter()
        .flat_map(|labels| [1, 3, 14].map(|depth| hops(depth, *labels, 7)))
        .map(|config| {
            traverse(collection, 1, &config)
                .into_iter()
                .map(|r| (r.target_id, r.depth, r.path))
                .collect()
        })
        .collect()
}

#[test]
fn a_traversal_answers_alike_from_the_shards_and_from_the_csr_snapshot() {
    for traverse in [
        Collection::traverse_bfs_config,
        Collection::traverse_dfs_config,
    ] {
        let (collection, _temp) = chain_collection(14);
        // Ten more edges out of 1: any other order of them shows.
        for target in 5..15 {
            add_edge(&collection, 100 + target, 1, target, "FAN");
        }
        let store = &collection.graph.edge_store;
        assert!(!store.csr_is_authoritative() && !store.csr_rebuild_due());
        let from_shards = answers(&collection, traverse);
        assert!(!store.csr_is_authoritative(), "control: read the shards");
        assert_eq!(from_shards[0].len(), 7, "control: the limit cuts");
        let _ = store.get_csr_snapshot();
        assert!(store.csr_is_authoritative());
        assert_eq!(answers(&collection, traverse), from_shards);
    }
}

#[test]
fn a_dfs_reads_the_csr_snapshot_as_a_bfs_does() {
    let (collection, _temp) = chain_collection(40);
    let store = &collection.graph.edge_store;
    assert!(store.csr_rebuild_due(), "control: enough writes to rebuild");
    assert!(!store.csr_is_authoritative(), "control: the CSR is stale");
    let results = collection.traverse_dfs_config(1, &hops(40, None, 100));
    assert_eq!(results.len(), 39);
    assert!(
        store.csr_is_authoritative(),
        "the walk read the snapshot, which rebuilds it"
    );
}
