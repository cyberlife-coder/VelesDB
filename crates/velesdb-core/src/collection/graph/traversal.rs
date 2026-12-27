//! Graph traversal algorithms for multi-hop queries.
//!
//! This module provides BFS-based traversal for variable-length path patterns
//! like `(a)-[*1..3]->(b)` in MATCH clauses.
//!
//! # Streaming Mode (EPIC-019 US-005)
//!
//! For large graphs, the module provides streaming iterators that yield results
//! lazily: what a caller does not ask for is not expanded, but every node
//! reached so far stays in memory.

use super::EdgeStore;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::collections::VecDeque;
use std::time::Instant;

/// Number of queue pops between wall-clock deadline checks.
///
/// Gating `Instant::now()` behind this counter keeps the per-node clock cost
/// negligible while still aborting a runaway dense-graph traversal within a
/// bounded number of expansions.
pub(crate) const DEADLINE_CHECK_INTERVAL: u32 = 1024;

/// Returns `true` when a wall-clock `deadline` is set and has been reached.
///
/// Callers gate this behind a per-node counter (every
/// [`DEADLINE_CHECK_INTERVAL`] pops) so `Instant::now()` is not called per
/// node; the `None` case is a single branch with no clock read.
#[inline]
pub(super) fn deadline_exceeded(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

/// Periodic wall-clock deadline gate for a BFS/DFS loop head.
///
/// Increments `nodes_since_check`; only every [`DEADLINE_CHECK_INTERVAL`] pops
/// does it read the clock via [`deadline_exceeded`]. Returns `true` when the
/// deadline has been reached (caller should `break`). When `deadline` is
/// `None` this is a single branch with no clock read or counter cost.
#[inline]
pub(crate) fn deadline_reached(deadline: Option<Instant>, nodes_since_check: &mut u32) -> bool {
    if deadline.is_none() {
        return false;
    }
    *nodes_since_check += 1;
    if *nodes_since_check < DEADLINE_CHECK_INTERVAL {
        return false;
    }
    *nodes_since_check = 0;
    deadline_exceeded(deadline)
}

/// The traversal defaults (`DEFAULT_MAX_DEPTH`, `DEFAULT_TRAVERSAL_LIMIT`):
/// [`TraversalConfig::default`] uses them, and every surface that fills a
/// request's missing depth or `limit` reads them, so they cannot drift.
/// Defined where the persistence-free cost model reads them too.
pub use crate::collection::traversal_defaults::{DEFAULT_MAX_DEPTH, DEFAULT_TRAVERSAL_LIMIT};

/// Safety cap for maximum depth to prevent runaway traversals.
/// Only applied when user requests unbounded traversal (*).
///
/// Note: Neo4j and ArangoDB do NOT impose hard limits.
/// 100 is chosen to cover most real-world use cases:
/// - Social networks (6 degrees of separation)
/// - Dependency graphs (deep npm/cargo trees)
/// - Organizational hierarchies
/// - Knowledge graphs
pub const SAFETY_MAX_DEPTH: u32 = 100;

/// Stack-allocated path type used internally by BFS/DFS traversal.
///
/// Most graph queries are depth 1-3 (social networks, knowledge graphs).
/// `SmallVec<[u64; 4]>` stores up to 4 edge IDs inline (32 bytes on stack)
/// and only heap-allocates for deeper traversals, eliminating per-path
/// allocation overhead in the common case.
///
/// Note: [`TraversalResult::path`] uses `Vec<u64>` at the public API
/// boundary. This type is exposed for advanced internal use only.
pub type TraversalPath = SmallVec<[u64; 4]>;

/// Result of a graph traversal operation.
///
/// The `path` field is `Vec<u64>` at the public API boundary. Internally,
/// BFS state uses `SmallVec<[u64; 4]>` to avoid per-path heap allocation
/// for typical depth 1-3 traversals, but this is converted to `Vec` when
/// building the result.
#[derive(Debug, Clone)]
pub struct TraversalResult {
    /// The target node ID reached.
    pub target_id: u64,
    /// The path taken (list of edge IDs).
    pub path: Vec<u64>,
    /// Depth of the traversal (number of hops).
    pub depth: u32,
}

impl TraversalResult {
    /// Creates a new traversal result.
    #[must_use]
    pub fn new(target_id: u64, path: Vec<u64>, depth: u32) -> Self {
        Self {
            target_id,
            path,
            depth,
        }
    }
}

/// Configuration for graph traversal.
#[derive(Debug, Clone)]
pub struct TraversalConfig {
    /// Minimum number of hops (inclusive).
    pub min_depth: u32,
    /// Maximum number of hops (inclusive).
    pub max_depth: u32,
    /// Maximum number of results to return. A breadth-first traversal stops
    /// reading the graph once it has them; a depth-first one first discovers
    /// every node within `max_depth`, whatever the limit.
    ///
    /// Which results a limit keeps follows the order a node lists its edges
    /// in. In a collection that is insertion order while it is open, and
    /// ascending edge id once it is reopened; edges written since the last
    /// flush follow the saved ones, in the order they were written.
    pub limit: usize,
    /// Filter by relationship types (empty = all types).
    pub rel_types: Vec<String>,
    /// Optional wall-clock deadline. When set and reached, traversal stops
    /// expanding and returns the partial result accumulated so far (same
    /// convention as the `limit` / `MAX_VISITED_SIZE` guards). `None` (the
    /// default) disables the time bound entirely.
    pub deadline: Option<Instant>,
}

impl Default for TraversalConfig {
    fn default() -> Self {
        Self {
            min_depth: 1,
            max_depth: DEFAULT_MAX_DEPTH,
            limit: DEFAULT_TRAVERSAL_LIMIT,
            rel_types: Vec::new(),
            deadline: None,
        }
    }
}

impl TraversalConfig {
    /// Creates a config for a specific range (e.g., *1..3).
    ///
    /// Respects the caller's max_depth without artificial capping.
    /// For unbounded traversals, use `with_unbounded_range()` instead.
    #[must_use]
    pub fn with_range(min: u32, max: u32) -> Self {
        Self {
            min_depth: min,
            max_depth: max,
            ..Self::default()
        }
    }

    /// Creates a config for unbounded traversal (e.g., *1..).
    ///
    /// Applies SAFETY_MAX_DEPTH cap to prevent runaway traversals.
    #[must_use]
    pub fn with_unbounded_range(min: u32) -> Self {
        Self {
            min_depth: min,
            max_depth: SAFETY_MAX_DEPTH,
            ..Self::default()
        }
    }

    /// Sets the result limit.
    #[must_use]
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Filters by relationship types.
    #[must_use]
    pub fn with_rel_types(mut self, types: Vec<String>) -> Self {
        self.rel_types = types;
        self
    }

    /// Sets a custom max depth (for advanced use cases).
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Sets a wall-clock deadline after which traversal returns its partial
    /// result instead of continuing to expand.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }
}

/// BFS state for traversal (parent-pointer variant).
///
/// Path reconstruction is deferred to result collection via a shared
/// `FxHashMap<u64, (u64, u64)>` (target -> (parent, edge_id)).
/// This eliminates per-edge `SmallVec` clones during frontier expansion.
#[derive(Debug)]
pub(super) struct BfsState {
    /// Current node ID.
    pub(super) node_id: u64,
    /// Current depth.
    pub(super) depth: u32,
}

/// Reconstructs the edge-ID path from `target` back to `source` using parent pointers.
///
/// Walks the parent chain `target -> parent -> ... -> source` collecting edge IDs,
/// then reverses to produce source-to-target order.  Returns an empty `Vec` if
/// `target == source` (the traversal root has no parent entry).
///
/// A parent map built by a traversal is a tree rooted at `source`, so a path
/// has at most one edge per entry. The walk stops there: a map broken into a
/// cycle yields a wrong, bounded path instead of a loop that allocates until
/// the process runs out of memory.
#[must_use]
pub(super) fn reconstruct_path(
    target: u64,
    source: u64,
    parent_map: &FxHashMap<u64, (u64, u64)>,
) -> Vec<u64> {
    let mut path = Vec::new();
    let mut current = target;
    while current != source && path.len() < parent_map.len() {
        // A missing entry is unreachable in a correctly-built map.
        let Some(&(parent, edge_id)) = parent_map.get(&current) else {
            break;
        };
        path.push(edge_id);
        current = parent;
    }
    path.reverse();
    path
}

/// Direction of edge traversal used by the shared BFS helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BfsDirection {
    /// Follow outgoing edges (source -> target).
    Forward,
    /// Follow incoming edges (target -> source).
    Reverse,
}

/// Mutable state of one BFS run, shared by the CSR and legacy expansion paths.
struct BfsWalk<'a> {
    config: &'a TraversalConfig,
    source_id: u64,
    results: Vec<TraversalResult>,
    visited: FxHashSet<u64>,
    queue: VecDeque<BfsState>,
    /// Parent-pointer map: target_node -> (parent_node, edge_id).
    /// O(visited_nodes) memory vs O(visited_nodes * avg_depth) for path cloning.
    parent_map: FxHashMap<u64, (u64, u64)>,
}

impl<'a> BfsWalk<'a> {
    /// Starts a walk at `source_id`, marked visited so cycles back to it
    /// cause no duplicate work.
    fn new(config: &'a TraversalConfig, source_id: u64) -> Self {
        let mut visited = FxHashSet::default();
        visited.insert(source_id);
        let mut queue = VecDeque::new();
        queue.push_back(BfsState {
            node_id: source_id,
            depth: 0,
        });
        Self {
            config,
            source_id,
            results: Vec::new(),
            visited,
            queue,
            parent_map: FxHashMap::default(),
        }
    }

    fn limit_reached(&self) -> bool {
        self.results.len() >= self.config.limit
    }

    /// Processes a single BFS candidate: checks depth, visited status, records
    /// parent pointer, emits result if within depth range, and enqueues for
    /// further expansion.
    #[inline]
    fn visit(&mut self, target: u64, edge_id: u64, parent: &BfsState) {
        let new_depth = parent.depth + 1;
        if new_depth > self.config.max_depth {
            return;
        }
        if self.visited.insert(target) {
            self.parent_map.insert(target, (parent.node_id, edge_id));

            if new_depth >= self.config.min_depth {
                let path = reconstruct_path(target, self.source_id, &self.parent_map);
                self.results
                    .push(TraversalResult::new(target, path, new_depth));
            }
            if new_depth < self.config.max_depth {
                self.queue.push_back(BfsState {
                    node_id: target,
                    depth: new_depth,
                });
            }
        }
    }
}

/// Core BFS loop shared by forward and reverse traversal.
///
/// Uses parent-pointer map instead of per-state path cloning.
/// Paths are reconstructed lazily only for nodes that qualify as results
/// (depth >= min_depth), eliminating O(visited * avg_depth) clone overhead.
///
/// For forward direction, uses CSR zero-copy path when snapshot exists,
/// avoiding `GraphEdge` cloning. Reverse direction always uses legacy path
/// since the CSR snapshot only covers outgoing edges.
#[must_use]
fn bfs_traverse_directed(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
    direction: BfsDirection,
) -> Vec<TraversalResult> {
    let mut walk = BfsWalk::new(config, source_id);

    // Pre-build a FxHashSet<&str> once for the entire traversal, not per-node.
    let rel_filter: FxHashSet<&str> = config.rel_types.iter().map(String::as_str).collect();

    // Use CSR zero-copy path for forward traversal when snapshot exists.
    let use_csr = direction == BfsDirection::Forward && edge_store.has_csr_snapshot();

    // Start at the threshold so an already-expired deadline aborts on the
    // first pop; otherwise the clock is only read every N pops.
    let mut nodes_since_check = DEADLINE_CHECK_INTERVAL;
    while let Some(state) = walk.queue.pop_front() {
        if walk.limit_reached() {
            break;
        }
        if deadline_reached(config.deadline, &mut nodes_since_check) {
            break;
        }
        if use_csr {
            process_bfs_csr(edge_store, &state, &rel_filter, &mut walk);
        } else {
            let edges = match direction {
                BfsDirection::Forward => edge_store.get_outgoing(state.node_id),
                BfsDirection::Reverse => edge_store.get_incoming(state.node_id),
            };
            process_bfs_neighbors(&edges, &state, &rel_filter, direction, &mut walk);
        }
    }

    walk.results
}

/// CSR zero-copy BFS expansion for forward traversal.
///
/// Reads target IDs, edge IDs, and interned labels from contiguous memory
/// instead of cloning full `GraphEdge` objects (96+ bytes each).
/// Uses parent-pointer insertion instead of path cloning.
/// Only emits results for newly-discovered nodes (no duplicates).
#[inline]
fn process_bfs_csr(
    edge_store: &EdgeStore,
    state: &BfsState,
    rel_filter: &FxHashSet<&str>,
    walk: &mut BfsWalk<'_>,
) {
    let Some(snapshot) = edge_store.csr_snapshot() else {
        return;
    };
    for (target, edge_id) in snapshot.followed_edges(state.node_id, rel_filter) {
        if walk.limit_reached() {
            break;
        }
        walk.visit(target, edge_id, state);
    }
}

/// Processes neighbors for a single BFS level: filters edges, records results,
/// and enqueues unvisited nodes for the next hop.
/// Uses parent-pointer insertion instead of path cloning.
/// Only emits results for newly-discovered nodes (no duplicates).
#[inline]
fn process_bfs_neighbors(
    edges: &[&super::GraphEdge],
    state: &BfsState,
    rel_filter: &FxHashSet<&str>,
    direction: BfsDirection,
    walk: &mut BfsWalk<'_>,
) {
    for edge in edges {
        if walk.limit_reached() {
            break;
        }
        if !rel_filter.is_empty() && !rel_filter.contains(edge.label()) {
            continue;
        }
        let next_node = match direction {
            BfsDirection::Forward => edge.target(),
            BfsDirection::Reverse => edge.source(),
        };
        walk.visit(next_node, edge.id(), state);
    }
}

/// Performs BFS traversal from a source node.
///
/// Finds all paths from `source_id` within the configured depth range.
/// Uses iterative BFS with `VecDeque` for better cache locality.
///
/// # Arguments
///
/// * `edge_store` - The edge storage to traverse.
/// * `source_id` - Starting node ID.
/// * `config` - Traversal configuration.
///
/// # Returns
///
/// Vector of traversal results, limited by `config.limit`.
#[must_use]
pub fn bfs_traverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    bfs_traverse_directed(edge_store, source_id, config, BfsDirection::Forward)
}

/// Performs BFS traversal in the reverse direction (following incoming edges).
#[must_use]
pub fn bfs_traverse_reverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    bfs_traverse_directed(edge_store, source_id, config, BfsDirection::Reverse)
}

// Tests moved to traversal_tests.rs per project rules
