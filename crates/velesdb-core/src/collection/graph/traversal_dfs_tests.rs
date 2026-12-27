//! Tests for `traversal_dfs` — the DFS shared by `EdgeStore` and collections.

use super::traversal_dfs::dfs_traverse;
use super::{EdgeStore, GraphEdge, TraversalConfig};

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
fn a_node_met_first_at_max_depth_is_reached_through_its_shorter_path() {
    // 1 -> 2 -> 3 and 1 -> 3 -> 4: a visit-once depth-first walk meets 3
    // through 2 at depth 2, the bound, but 3 is one hop from 1 and 4 is two.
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
        vec![(2, 1, vec![10]), (3, 1, vec![11]), (4, 2, vec![11, 13])]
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
    // 1 100 leaves, chain edge first: 1 200 distinct nodes behind 110 000
    // edges into them. The #906 bound counts nodes, not edges.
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

/// Runs the DFS loop over `store`, counting how often it lists a node's
/// edges.
fn counted_dfs(store: &EdgeStore, source: u64, cfg: &TraversalConfig) -> (usize, usize) {
    let mut expansions = 0usize;
    let results = super::traversal_dfs::dfs_traverse_with(source, cfg, usize::MAX, |node| {
        expansions += 1;
        let edges = store.get_outgoing(node).into_iter();
        edges.map(|edge| (edge.target(), edge.id()))
    });
    (results.len(), expansions)
}

#[test]
fn a_chain_with_shortcuts_expands_each_node_at_most_once() {
    // The chain 0 -> ... -> 2999 plus a shortcut 0 -> k to every node, chain
    // edge first: depth-first meets every node deep before shallow.
    let n = 3_000u64;
    let mut edges: Vec<(u64, u64, u64, &str)> = (0..n - 1).map(|k| (k, k, k + 1, "A")).collect();
    edges.extend((2..n).map(|k| (n + k, 0, k, "A")));
    let (reached, expansions) = counted_dfs(&store_with(&edges), 0, &config(1, 3_000, 10_000));
    assert_eq!(reached as u64, n - 1, "every node is reached");
    assert!(expansions as u64 <= n, "{expansions} expansions");
}

#[test]
fn a_complete_digraph_expands_each_node_at_most_once() {
    let n = 200u64;
    let edges: Vec<(u64, u64, u64, &str)> = (0..n)
        .flat_map(|s| {
            (0..n)
                .filter(move |&t| t != s)
                .map(move |t| (s * n + t, s, t, "A"))
        })
        .collect();
    let (reached, expansions) = counted_dfs(&store_with(&edges), 0, &config(1, 199, 10_000));
    assert_eq!(reached as u64, n - 1, "every node is reached");
    assert!(expansions as u64 <= n, "{expansions} expansions");
}

#[test]
fn a_limited_walk_is_a_prefix_of_the_unlimited_one() {
    let store = store_with(&[
        (10, 1, 2, "A"),
        (11, 1, 3, "A"),
        (12, 2, 3, "A"),
        (13, 3, 4, "A"),
        (14, 4, 5, "A"),
        (15, 4, 2, "A"),
        (16, 2, 5, "A"),
    ]);
    let key = |results: &[super::TraversalResult]| -> Vec<(u64, u32, Vec<u64>)> {
        results
            .iter()
            .map(|r| (r.target_id, r.depth, r.path.clone()))
            .collect()
    };
    let all = dfs_traverse(&store, 1, &config(1, 3, 100));
    assert_eq!(all.len(), 4, "control: 2, 3, 4 and 5 are reached");
    for limit in 0..=all.len() {
        let limited = dfs_traverse(&store, 1, &config(1, 3, limit));
        assert_eq!(key(&limited), key(&all[..limit]), "limit {limit}");
    }
}

#[test]
fn a_node_is_reported_at_its_fewest_hops_depth() {
    // A chain 1 -> ... -> 6 with shortcuts 1 -> {3, 5}, chain edge first.
    let mut edges: Vec<(u64, u64, u64, &str)> =
        (1..6u64).map(|k| (100 + k, k, k + 1, "A")).collect();
    edges.extend([3u64, 5].map(|k| (200 + k, 1, k, "A")));
    let store = store_with(&edges);
    let cfg = config(1, 5, 100);
    let depth_of = |results: Vec<super::TraversalResult>| {
        let mut depths: Vec<(u64, u32)> = results
            .into_iter()
            .map(|r| (r.target_id, r.depth))
            .collect();
        depths.sort_unstable();
        depths
    };
    let bfs = depth_of(super::bfs_traverse(&store, 1, &cfg));
    assert_eq!(bfs.len(), 5, "control: every node is reached");
    assert_eq!(depth_of(dfs_traverse(&store, 1, &cfg)), bfs);
}

#[test]
fn the_visited_bound_still_caps_one_hub() {
    // Issue #906: a hub with more neighbors than MAX_VISITED_SIZE adds no
    // more than the bound.
    let fanout = super::MAX_VISITED_SIZE as u64 + 5;
    let edges: Vec<(u64, u64, u64, &str)> = (1..=fanout).map(|t| (t, 0, t, "E")).collect();
    let results = dfs_traverse(&store_with(&edges), 0, &config(1, 3, usize::MAX));
    assert_eq!(
        results.len(),
        super::MAX_VISITED_SIZE - 1,
        "the source counts"
    );
}

#[test]
fn a_deadline_already_passed_stops_the_walk_before_its_first_node() {
    let store = branching_store();
    let expired = config(1, 5, 100).with_deadline(std::time::Instant::now());
    assert!(dfs_traverse(&store, 1, &expired).is_empty());
}
