//! Tests for `ParallelTraverser::dfs_parallel`.

use super::{ParallelConfig, ParallelTraverser, TraversalResult, TraversalStats};

/// `(node, depth)` of every result, sorted.
fn reached(results: &[TraversalResult]) -> Vec<(u64, u32)> {
    let mut reached: Vec<_> = results.iter().map(|r| (r.end_node, r.depth)).collect();
    reached.sort_unstable();
    reached
}

#[test]
fn test_dfs_reaches_a_node_through_its_shorter_path() {
    // 1 -> 2 -> 4 -> 5 and 1 -> 3 -> 6 -> 4: a visit-once walk that takes 3
    // first meets 4 at depth 3, not 2, and misses 5 under that bound.
    let adjacency = |node: u64| -> Vec<(u64, u64)> {
        match node {
            1 => vec![(2, 10), (3, 11)],
            2 => vec![(4, 12)],
            3 => vec![(6, 13)],
            6 => vec![(4, 14)],
            4 => vec![(5, 15)],
            _ => vec![],
        }
    };
    for max_depth in 0..5 {
        let traverser = ParallelTraverser::with_config(
            ParallelConfig::new()
                .with_max_depth(max_depth)
                .with_limit(100),
        );
        let (dfs, stats) = traverser.dfs_parallel(&[1, 2], adjacency);
        let (bfs, _) = traverser.bfs_parallel(&[1, 2], adjacency);
        assert_eq!(reached(&dfs), reached(&bfs), "max_depth {max_depth}");
        for result in &dfs {
            assert_eq!(result.path.len(), result.depth as usize, "{result:?}");
        }
        assert_eq!(stats.raw_results, dfs.len());
    }
}

#[test]
fn test_dfs_limit_counts_the_start_node() {
    let adjacency = |node: u64| -> Vec<(u64, u64)> {
        match node {
            1 => vec![(2, 10), (3, 11)],
            2 => vec![(4, 12), (5, 13)],
            3 => vec![(6, 14)],
            _ => vec![],
        }
    };
    for limit in 0..8 {
        let traverser = ParallelTraverser::with_config(
            ParallelConfig::new().with_max_depth(3).with_limit(limit),
        );
        let (results, stats) = traverser.dfs_parallel(&[1], adjacency);
        assert_eq!(results.len(), limit.min(6), "limit {limit}");
        assert_eq!(stats.raw_results, limit.clamp(1, 6), "limit {limit}");
    }
}

/// A hub with more spokes than a collection's DFS discovers nodes.
#[test]
fn test_dfs_reaches_past_the_visited_bound_of_a_collection() {
    let spokes = crate::collection::graph::MAX_VISITED_SIZE as u64 + 5;
    let adjacency = |node: u64| -> Vec<(u64, u64)> {
        if node == 0 {
            (1..=spokes).map(|spoke| (spoke, spoke)).collect()
        } else {
            vec![]
        }
    };
    let traverser =
        ParallelTraverser::with_config(ParallelConfig::new().with_max_depth(1).with_limit(300_000));
    let (dfs, _) = traverser.dfs_parallel(&[0], adjacency);
    let (bfs, _) = traverser.bfs_parallel(&[0], adjacency);
    assert_eq!(dfs.len() as u64, spokes + 1, "the hub included");
    assert_eq!(reached(&dfs), reached(&bfs));
}

/// Two starts, one walk each: every result names the start it was reached
/// from, and the counters add both walks up as `bfs_parallel`'s do.
#[test]
fn test_dfs_results_name_their_start_and_are_counted() {
    // 1 -> 2 -> 3 and 10 -> 11, 10 -> 12.
    let adjacency = |node: u64| -> Vec<(u64, u64)> {
        match node {
            1 => vec![(2, 100)],
            2 => vec![(3, 101)],
            10 => vec![(11, 102), (12, 103)],
            _ => vec![],
        }
    };
    let traverser =
        ParallelTraverser::with_config(ParallelConfig::new().with_max_depth(5).with_limit(100));
    let run = |results: Vec<TraversalResult>, stats: TraversalStats| {
        let mut starts: Vec<_> = results.iter().map(|r| (r.start_node, r.end_node)).collect();
        starts.sort_unstable();
        (
            starts,
            stats.nodes_visited.into_inner(),
            stats.edges_traversed.into_inner(),
        )
    };
    let (results, stats) = traverser.dfs_parallel(&[1, 10], adjacency);
    let dfs = run(results, stats);
    let pairs = [(1, 1), (1, 2), (1, 3), (10, 10), (10, 11), (10, 12)];
    assert_eq!(dfs.0, pairs);
    assert_eq!(dfs.1, 6, "nodes visited");
    assert_eq!(dfs.2, 4, "edges traversed");
    let (results, stats) = traverser.bfs_parallel(&[1, 10], adjacency);
    assert_eq!(dfs, run(results, stats));
}
