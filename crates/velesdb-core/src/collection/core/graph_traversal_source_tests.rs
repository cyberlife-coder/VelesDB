//! Tests for where a collection's traversals read their edges: the shards
//! while few writes are pending, the CSR snapshot otherwise.

use crate::collection::graph::{GraphEdge, TraversalConfig, TraversalResult};
use crate::collection::types::Collection;
use crate::error::Result;
use crate::guardrails::QueryLimits;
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
    // The chains are longer than a traversal may go by default.
    let limits = QueryLimits::default().with_max_depth(100);
    collection.runtime.guard_rails.update_limits(&limits);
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
    traverse: impl Fn(&Collection, u64, &TraversalConfig) -> Result<Vec<TraversalResult>>,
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
                .expect("test: traversal")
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
    let results = collection
        .traverse_dfs_config(1, &hops(40, None, 100))
        .expect("test: traversal");
    assert_eq!(results.len(), 39);
    assert!(
        store.csr_is_authoritative(),
        "the walk read the snapshot, which rebuilds it"
    );
}

/// The shard that holds the edges out of node 1 (a collection's store keeps
/// node `n` in shard `n % 256`): once a build has read it, a new edge out of
/// node 1 is missing from what it publishes.
const SHARD_OF_NODE_1: usize = 1;

/// A collection's traversal, from a node, under a config.
type Traverse = fn(&Collection, u64, &TraversalConfig) -> crate::Result<Vec<TraversalResult>>;

/// Both walks of a collection.
const WALKS: [Traverse; 2] = [
    Collection::traverse_bfs_config,
    Collection::traverse_dfs_config,
];

/// Writes `count` edges out of node 1, to nodes no other edge reaches.
fn fan_out(collection: &Collection, count: u64) {
    let store = &collection.graph.edge_store;
    let first = store.max_edge_id().map_or(1, |id| id + 1);
    for id in first..first + count {
        let edge = GraphEdge::new(id, 1, 1_000 + id, "FAN").expect("test: valid edge");
        store.add_edge(edge).expect("test: add edge");
    }
}

/// How many nodes `walk` reaches one hop from node 1.
fn fan_reached(collection: &Collection, walk: Traverse) -> usize {
    let reached = walk(collection, 1, &hops(1, None, 10_000));
    reached.expect("test: traversal").len()
}

/// A collection whose node 1 has 70 edges and whose CSR snapshot, holding
/// none of them, is due for a rebuild.
fn stale_fan() -> (Collection, TempDir) {
    let (collection, temp) = chain_collection(0);
    fan_out(&collection, 70);
    assert!(
        collection.graph.edge_store.csr_rebuild_due(),
        "control: a traversal may rebuild"
    );
    (collection, temp)
}

/// Runs `act` once, when the build this observes has read node 1's shard.
fn after_node_1(mut act: impl FnMut()) -> impl FnMut(usize) {
    move |shard| {
        if shard == SHARD_OF_NODE_1 {
            act();
        }
    }
}

#[test]
fn a_traversal_during_a_build_sees_every_acknowledged_write() {
    for walk in WALKS {
        let (collection, _temp) = stale_fan();
        let mut during = Vec::new();
        collection
            .graph
            .edge_store
            .rebuild_csr_observed(after_node_1(|| {
                during.push(fan_reached(&collection, walk));
                fan_out(&collection, 1);
                during.push(fan_reached(&collection, walk));
            }));
        assert_eq!(during, [70, 71], "written before, then during the build");
        assert_eq!(fan_reached(&collection, walk), 71, "after the build");
    }
}

#[test]
fn a_write_during_build_read_snapshot_stays_seen() {
    for walk in WALKS {
        let (collection, _temp) = stale_fan();
        let store = &collection.graph.edge_store;
        store.build_read_snapshot_observed(after_node_1(|| fan_out(&collection, 1)));
        assert_eq!(fan_reached(&collection, walk), 71);
        assert!(!store.csr_is_authoritative(), "a build of 70 edges");
        assert!(!store.has_read_snapshot(), "neither index holds the 71st");
        assert_eq!(store.get_neighbors(1).len(), 71);
        assert_eq!(store.outgoing_degree(1), 71);
        assert_eq!(store.get_csr_snapshot().degree(1), 71);
    }
}

#[test]
fn an_older_build_never_replaces_a_newer_one() {
    for walk in WALKS {
        let (collection, _temp) = stale_fan();
        let store = &collection.graph.edge_store;
        store.rebuild_csr_observed(after_node_1(|| {
            // Enough writes for the walk to want a build of its own, newer
            // than the one under way.
            fan_out(&collection, 70);
            assert_eq!(fan_reached(&collection, walk), 140);
        }));
        assert_eq!(fan_reached(&collection, walk), 140);
        assert_eq!(store.get_csr_snapshot().degree(1), 140);
    }
}

/// Deleting a node asks its degree first: an index that missed the edges
/// written during its build answered 0, and the edges outlived the node.
#[test]
fn a_node_linked_during_a_build_is_deleted_with_its_edges() {
    let (collection, _temp) = chain_collection(3);
    let store = &collection.graph.edge_store;
    store.build_read_snapshot_observed(after_node_1(|| {
        add_edge(&collection, 900, 257, 2, "LATE");
    }));
    assert_eq!(store.outgoing_degree(257), 1);
    collection.delete(&[257]).expect("test: delete");
    assert!(!store.contains_edge(900));
}

/// A collection with an edge `1 -> 1_000 + id` for each of `ids`, written one
/// by one in that order.
fn fan_of(ids: impl IntoIterator<Item = u64>) -> (Collection, TempDir) {
    let (collection, temp) = chain_collection(0);
    for id in ids {
        add_edge(&collection, id, 1, 1_000 + id, "FAN");
    }
    (collection, temp)
}

/// The edges `walk` follows out of node 1, in order, up to `limit`.
fn followed(collection: &Collection, walk: Traverse, limit: usize) -> Vec<u64> {
    let results = walk(collection, 1, &hops(1, None, limit)).expect("test: traversal");
    results.into_iter().flat_map(|r| r.path).collect()
}

#[test]
fn a_reopened_graph_lists_its_saved_edges_in_ascending_id() {
    let (collection, temp) = fan_of((1..=40).rev());
    for walk in WALKS {
        assert_eq!(followed(&collection, walk, 4), [40, 39, 38, 37], "live");
    }
    collection.flush().expect("test: flush");
    drop(collection);
    for reopen in 0..4 {
        let collection = Collection::open(temp.path().to_path_buf()).expect("test: reopen");
        for walk in WALKS {
            assert_eq!(followed(&collection, walk, 4), [1, 2, 3, 4], "{reopen}");
        }
    }
}

#[test]
fn edges_replayed_from_the_log_follow_the_saved_ones_as_written() {
    let (collection, temp) = fan_of([3, 1, 2]);
    collection.flush().expect("test: flush");
    for id in [9, 7, 8] {
        add_edge(&collection, id, 1, 1_000 + id, "FAN");
    }
    drop(collection);
    for reopen in 0..2 {
        let collection = Collection::open(temp.path().to_path_buf()).expect("test: reopen");
        for walk in WALKS {
            let order = followed(&collection, walk, 10);
            assert_eq!(order, [1, 2, 3, 9, 7, 8], "{reopen}");
        }
    }
}
