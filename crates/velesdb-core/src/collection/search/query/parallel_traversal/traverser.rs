//! ParallelTraverser: parallel BFS/DFS across multiple start nodes (EPIC-051 US-001).
//!
//! Uses rayon to parallelize traversal from independent start nodes.

use super::{ParallelConfig, TraversalResult, TraversalStats};
use crate::collection::graph::traversal_dfs::until_deadline;
use crate::collection::graph::TraversalConfig;
use rustc_hash::FxHashSet;
use std::collections::VecDeque;

/// Parallel traversal engine using rayon for start-node parallelism.
///
/// Each start node's traversal is independent, making it embarrassingly parallel.
/// Results are merged and deduplicated after all traversals complete.
///
/// The adjacency closure returns `Vec<(neighbor_id, edge_id)>` tuples.
#[derive(Debug, Default)]
pub struct ParallelTraverser {
    config: ParallelConfig,
}

impl ParallelTraverser {
    /// Creates a new parallel traverser with default config.
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: ParallelConfig::default(),
        }
    }

    /// Creates a traverser with the given config.
    #[must_use]
    pub fn with_config(config: ParallelConfig) -> Self {
        Self { config }
    }

    /// Executes BFS from multiple start nodes in parallel.
    ///
    /// Returns deduplicated results sorted by score (descending).
    /// The start node itself is included in results at depth 0.
    ///
    /// # Arguments
    /// * `start_nodes` - Node IDs to start BFS from
    /// * `adjacency` - Closure returning `Vec<(neighbor_id, edge_id)>` for a given node
    pub fn bfs_parallel<F>(
        &self,
        start_nodes: &[u64],
        adjacency: F,
    ) -> (Vec<TraversalResult>, TraversalStats)
    where
        F: Fn(u64) -> Vec<(u64, u64)> + Send + Sync,
    {
        self.run_parallel(start_nodes, |start, stats| {
            self.bfs_single(start, &adjacency, stats)
        })
    }

    /// Executes DFS from multiple start nodes in parallel.
    ///
    /// Each start node runs the walk of a collection's DFS
    /// ([`dfs_traverse`](crate::collection::graph::dfs_traverse)): every node
    /// within `max_depth` hops is reached once, at its fewest-hops depth. The
    /// results are merged as [`Self::bfs_parallel`] merges them, the start
    /// node included at depth 0.
    pub fn dfs_parallel<F>(
        &self,
        start_nodes: &[u64],
        adjacency: F,
    ) -> (Vec<TraversalResult>, TraversalStats)
    where
        F: Fn(u64) -> Vec<(u64, u64)> + Send + Sync,
    {
        self.run_parallel(start_nodes, |start, stats| {
            self.dfs_single(start, &adjacency, stats)
        })
    }

    /// Merge results from multiple traversals and deduplicate by path signature.
    ///
    /// Results are sorted by score descending (highest first).
    /// Applies the configured limit after deduplication.
    #[must_use]
    pub fn merge_and_deduplicate(&self, results: Vec<TraversalResult>) -> Vec<TraversalResult> {
        let mut seen = FxHashSet::default();
        let mut unique: Vec<TraversalResult> = results
            .into_iter()
            .filter(|r| seen.insert(r.path_signature()))
            .collect();

        // Sort by score descending (highest first), break ties by depth ascending
        unique.sort_unstable_by(|a, b| {
            let score_cmp = b
                .score
                .unwrap_or(f32::NEG_INFINITY)
                .total_cmp(&a.score.unwrap_or(f32::NEG_INFINITY));
            score_cmp.then_with(|| a.depth.cmp(&b.depth))
        });
        unique.truncate(self.config.limit);
        unique
    }

    /// Dispatches parallel or sequential traversal, then merges and deduplicates.
    fn run_parallel<F>(
        &self,
        start_nodes: &[u64],
        single: F,
    ) -> (Vec<TraversalResult>, TraversalStats)
    where
        F: Fn(u64, &TraversalStats) -> Vec<TraversalResult> + Send + Sync,
    {
        let stats = TraversalStats::new();

        let results: Vec<Vec<TraversalResult>> =
            if self.config.should_parallelize(start_nodes.len()) {
                crate::pools::map(start_nodes, |&start| single(start, &stats))
            } else {
                start_nodes
                    .iter()
                    .map(|&start| single(start, &stats))
                    .collect()
            };

        let all_results: Vec<TraversalResult> = results.into_iter().flatten().collect();
        let raw_count = all_results.len();
        let deduplicated = self.merge_and_deduplicate(all_results);

        let mut final_stats = stats;
        final_stats.start_nodes_count = start_nodes.len();
        final_stats.raw_results = raw_count;
        final_stats.deduplicated_results = deduplicated.len();

        (deduplicated, final_stats)
    }

    /// Depth-first traversal from one start node, itself at depth 0. As in
    /// [`Self::bfs_single`], `max_depth` alone bounds the nodes it discovers.
    fn dfs_single<F>(
        &self,
        start: u64,
        adjacency: &F,
        stats: &TraversalStats,
    ) -> Vec<TraversalResult>
    where
        F: Fn(u64) -> Vec<(u64, u64)> + Send + Sync,
    {
        let config = TraversalConfig::with_range(1, self.config.max_depth)
            .with_limit(self.config.limit.saturating_sub(1));
        let reached = until_deadline(start, &config, usize::MAX, |node| {
            let neighbors = adjacency(node);
            stats.add_edges_traversed(neighbors.len());
            neighbors
        });
        let mut results = vec![TraversalResult::new(start, start, Vec::new(), 0)];
        results.extend(
            reached
                .into_iter()
                .map(|r| TraversalResult::new(start, r.target_id, r.path, r.depth)),
        );
        stats.add_nodes_visited(results.len());
        results
    }

    /// Breadth-first traversal from one start node, itself at depth 0.
    fn bfs_single<F>(
        &self,
        start: u64,
        adjacency: &F,
        stats: &TraversalStats,
    ) -> Vec<TraversalResult>
    where
        F: Fn(u64) -> Vec<(u64, u64)> + Send + Sync,
    {
        let mut results = Vec::new();
        let mut visited = FxHashSet::default();
        let mut queue: VecDeque<(u64, Vec<u64>, u32)> = VecDeque::new();

        visited.insert(start);
        stats.add_nodes_visited(1);
        results.push(TraversalResult::new(start, start, Vec::new(), 0));
        queue.push_back((start, Vec::new(), 0));

        while let Some((node, path, depth)) = queue.pop_front() {
            if depth >= self.config.max_depth || results.len() >= self.config.limit {
                break;
            }

            let neighbors = adjacency(node);
            stats.add_edges_traversed(neighbors.len());

            for (neighbor, edge_id) in neighbors {
                // Stop expanding this node's neighbors once the budget is hit so a
                // high fan-out node cannot blow past the limit in a single step.
                if results.len() >= self.config.limit {
                    break;
                }
                if visited.insert(neighbor) {
                    stats.add_nodes_visited(1);
                    let mut new_path = path.clone();
                    new_path.push(edge_id);
                    let new_depth = depth + 1;
                    results.push(TraversalResult::new(
                        start,
                        neighbor,
                        new_path.clone(),
                        new_depth,
                    ));
                    queue.push_back((neighbor, new_path, new_depth));
                }
            }
        }

        results
    }
}
