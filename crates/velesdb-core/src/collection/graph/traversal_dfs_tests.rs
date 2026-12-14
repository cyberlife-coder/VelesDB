//! Tests for `traversal_dfs` — the DFS shared by `EdgeStore` and collections.

use super::traversal_dfs::{dfs_traverse, expand_dfs_neighbors, DfsEntry, DfsFrontier};
use super::{EdgeStore, GraphEdge, TraversalConfig};
use rustc_hash::{FxHashMap, FxHashSet};

fn store_with(edges: &[(u64, u64, u64, &str)]) -> EdgeStore {
    let mut store = EdgeStore::new();
    for &(id, source, target, label) in edges {
        store
            .add_edge(GraphEdge::new(id, source, target, label).expect("test: valid edge"))
            .expect("test: add edge");
    }
    store
}

fn config(min_depth: u32, max_depth: u32, limit: usize) -> TraversalConfig {
    TraversalConfig {
        min_depth,
        max_depth,
        limit,
        rel_types: Vec::new(),
        deadline: None,
    }
}

/// 1 -> 2 -> 4, 1 -> 3: depth-first reaches 4 before 3.
fn branching_store() -> EdgeStore {
    store_with(&[(10, 1, 2, "A"), (11, 1, 3, "A"), (12, 2, 4, "A")])
}

#[test]
fn walks_depth_first_with_paths() {
    let results = dfs_traverse(&branching_store(), 1, &config(1, 5, 100));
    let order: Vec<(u64, u32, Vec<u64>)> = results
        .into_iter()
        .map(|r| (r.target_id, r.depth, r.path))
        .collect();
    assert_eq!(
        order,
        vec![(2, 1, vec![10]), (4, 2, vec![10, 12]), (3, 1, vec![11])]
    );
}

#[test]
fn a_node_reached_twice_is_one_result() {
    // Two edges into 2, and a diamond 1 -> {2, 3} -> 4.
    let store = store_with(&[
        (10, 1, 2, "A"),
        (11, 1, 2, "B"),
        (12, 1, 3, "A"),
        (13, 2, 4, "A"),
        (14, 3, 4, "A"),
    ]);
    let mut targets: Vec<u64> = dfs_traverse(&store, 1, &config(1, 5, 100))
        .into_iter()
        .map(|r| r.target_id)
        .collect();
    targets.sort_unstable();
    assert_eq!(targets, vec![2, 3, 4]);
}

#[test]
fn honours_min_depth_max_depth_limit_and_labels() {
    let store = branching_store();
    let deep_only: Vec<u64> = dfs_traverse(&store, 1, &config(2, 5, 100))
        .into_iter()
        .map(|r| r.target_id)
        .collect();
    assert_eq!(deep_only, vec![4]);

    assert!(dfs_traverse(&store, 1, &config(1, 1, 100))
        .iter()
        .all(|r| r.depth == 1));
    assert_eq!(dfs_traverse(&store, 1, &config(1, 5, 2)).len(), 2);

    let labelled = store_with(&[(10, 1, 2, "KNOWS"), (11, 1, 3, "BLOCKED")]);
    let knows = TraversalConfig {
        rel_types: vec!["KNOWS".to_string()],
        ..config(1, 3, 100)
    };
    let reached: Vec<u64> = dfs_traverse(&labelled, 1, &knows)
        .into_iter()
        .map(|r| r.target_id)
        .collect();
    assert_eq!(reached, vec![2]);
}

#[test]
fn terminates_on_a_cycle() {
    let store = store_with(&[(10, 1, 2, "A"), (11, 2, 3, "A"), (12, 3, 1, "A")]);
    let targets: Vec<u64> = dfs_traverse(&store, 1, &config(1, 100, 100))
        .into_iter()
        .map(|r| r.target_id)
        .collect();
    assert_eq!(targets, vec![2, 3]);
}

#[test]
fn expand_dfs_neighbors_bounds_push_growth() {
    // Regression (#906): a single high-out-degree hub must not push more
    // than `max_pending` neighbors into the stack at PUSH time. The pop-time
    // `reached.len()` guard does NOT cover this, because DFS queues
    // neighbors before they are popped.
    let fanout = 5_000u64;
    let edges: Vec<(u64, u64, u64, &str)> = (1..=fanout).map(|t| (t, 0, t, "E")).collect();
    let store = store_with(&edges);

    let rel_filter: FxHashSet<&str> = FxHashSet::default();
    let reached: FxHashMap<u64, u32> = FxHashMap::default();
    let mut stack: Vec<DfsEntry> = Vec::new();
    let mut queued: FxHashSet<u64> = FxHashSet::default();
    let max_pending = 10usize;

    let mut frontier = DfsFrontier {
        stack: &mut stack,
        queued: &mut queued,
        max_pending,
    };
    expand_dfs_neighbors(
        &store.get_outgoing(0),
        0,
        0,
        &rel_filter,
        &reached,
        &mut frontier,
    );

    assert_eq!(
        queued.len(),
        max_pending,
        "queued nodes stop at max_pending"
    );
    assert_eq!(stack.len(), max_pending, "and so does the stack");
}

#[test]
fn a_node_first_met_at_max_depth_is_still_expanded_from_its_shorter_path() {
    // 1 -> 2 -> 3 and 1 -> 3 -> 4: depth-first meets 3 through 2 at depth 2,
    // the bound, but 3 is one hop from 1 and 4 is two.
    let store = store_with(&[
        (10, 1, 2, "A"),
        (11, 1, 3, "A"),
        (12, 2, 3, "A"),
        (13, 3, 4, "A"),
    ]);
    let results = dfs_traverse(&store, 1, &config(1, 2, 100));
    let order: Vec<(u64, u32, Vec<u64>)> = results
        .into_iter()
        .map(|r| (r.target_id, r.depth, r.path))
        .collect();
    assert_eq!(
        order,
        vec![(2, 1, vec![10]), (3, 2, vec![10, 12]), (4, 2, vec![11, 13]),]
    );
}

#[test]
fn reaches_every_node_within_max_depth_that_bfs_reaches() {
    // A chain 1 -> 2 -> ... -> 8 with shortcuts 1 -> {3, 5, 7}, added after
    // the chain edge so a depth-first walk meets 3 through 2 first.
    let mut edges: Vec<(u64, u64, u64, &str)> =
        (1..8u64).map(|k| (100 + k, k, k + 1, "A")).collect();
    edges.extend([3u64, 5, 7].map(|k| (200 + k, 1, k, "A")));
    let store = store_with(&edges);
    for max_depth in 1..5 {
        let cfg = config(1, max_depth, 100);
        let mut dfs: Vec<u64> = dfs_traverse(&store, 1, &cfg)
            .into_iter()
            .map(|r| r.target_id)
            .collect();
        dfs.sort_unstable();
        let mut bfs: Vec<u64> = super::bfs_traverse(&store, 1, &cfg)
            .into_iter()
            .map(|r| r.target_id)
            .collect();
        bfs.sort_unstable();
        assert!(!bfs.is_empty(), "control: the walk reaches something");
        assert_eq!(dfs, bfs, "max_depth {max_depth}");
    }
}

#[test]
fn a_result_path_is_as_long_as_its_depth() {
    let store = store_with(&[
        (10, 1, 2, "A"),
        (11, 1, 3, "A"),
        (12, 2, 3, "A"),
        (13, 3, 4, "A"),
        (14, 4, 5, "A"),
        (15, 4, 2, "A"),
    ]);
    for max_depth in 1..6 {
        for result in dfs_traverse(&store, 1, &config(1, max_depth, 100)) {
            assert_eq!(result.path.len(), result.depth as usize, "{result:?}");
        }
    }
}

#[test]
fn a_node_pending_many_times_does_not_exhaust_the_queue_bound() {
    // A chain c1 -> ... -> c100 whose every node also points at the same
    // 1 100 leaves, chain edge first: the leaves stay pending while the walk
    // descends, so the stack holds each of them a hundred times — 110 000
    // entries for 1 200 distinct nodes. The #906 bound counts nodes.
    let (chain, leaves) = (100u64, 1_100u64);
    let mut edges: Vec<(u64, u64, u64, &str)> = Vec::new();
    let mut edge_id = 0u64;
    for c in 1..=chain {
        if c < chain {
            edge_id += 1;
            edges.push((edge_id, c, c + 1, "A"));
        }
        for leaf in 0..leaves {
            edge_id += 1;
            edges.push((edge_id, c, 1_000 + leaf, "A"));
        }
    }
    let store = store_with(&edges);
    let results = dfs_traverse(&store, 1, &config(1, 100, 10_000));
    assert_eq!(results.len() as u64, chain - 1 + leaves);
}
