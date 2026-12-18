//! Iterative depth-first traversal, the one DFS every graph surface runs.
//!
//! [`dfs_traverse`] walks a standalone [`EdgeStore`]; a collection's
//! `traverse_dfs_config` walks its sharded
//! [`ConcurrentEdgeStore`](super::ConcurrentEdgeStore) through the same
//! [`dfs_traverse_with`] loop, so a binding that holds a bare `EdgeStore`
//! (the Python `GraphStore`) and a collection answer a DFS identically.

use std::borrow::Borrow;

use rustc_hash::{FxHashMap, FxHashSet};

use super::traversal::{deadline_reached, reconstruct_path, DEADLINE_CHECK_INTERVAL};
use super::{EdgeStore, GraphEdge, TraversalConfig, TraversalResult, MAX_VISITED_SIZE};

/// Frontier entry: a node and the edge it was queued through.
///
/// The depth is not stored: it is read at pop time from the parent's current
/// depth, so a path and the depth reported with it cannot disagree.
#[derive(Debug, Clone, Copy)]
pub(super) struct DfsEntry {
    pub(super) node_id: u64,
    /// `(parent, edge_id)`; `None` for the traversal source.
    pub(super) via: Option<(u64, u64)>,
}

/// The DFS stack plus its growth cap.
pub(super) struct DfsFrontier<'a> {
    pub(super) stack: &'a mut Vec<DfsEntry>,
    /// Every node ever queued. The stack may hold a node several times (once
    /// per edge into it met before it is popped); this set holds it once.
    pub(super) queued: &'a mut FxHashSet<u64>,
    /// Maximum number of distinct queued nodes. Once `queued` reaches this,
    /// no further neighbors are queued.
    pub(super) max_pending: usize,
}

/// Performs an iterative DFS from `source_id` over a standalone [`EdgeStore`].
///
/// One result per reached node, in depth-first order, each carrying the
/// edge-ID path from `source_id`; the source itself is never a result. A
/// node is a result once, at the depth the walk first met it, so two edges
/// into it yield one result; met again on a shorter path it is expanded
/// again, so every node within `max_depth` hops is reached. That costs up
/// to one expansion per depth a node improves to: `O(edges × max_depth)` in
/// the worst case, `O(edges)` when no node is met deep before shallow.
/// `config.min_depth`, `max_depth`, `limit`, `rel_types` and `deadline` are
/// honoured as by a collection's `traverse_dfs_config`, which runs the same
/// loop, and the visited set is bounded by [`MAX_VISITED_SIZE`].
#[must_use]
pub fn dfs_traverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    dfs_traverse_with(source_id, config, |node| edge_store.get_outgoing(node))
}

/// The DFS loop, over any source of a node's outgoing edges.
///
/// `outgoing` is asked for a node's edges only when that node is expanded,
/// so an owned (`ConcurrentEdgeStore`) or borrowed (`EdgeStore`) edge list
/// both work without an extra copy.
pub(crate) fn dfs_traverse_with<E, F>(
    source_id: u64,
    config: &TraversalConfig,
    mut outgoing: F,
) -> Vec<TraversalResult>
where
    E: Borrow<GraphEdge>,
    F: FnMut(u64) -> Vec<E>,
{
    let rel_filter: FxHashSet<&str> = config.rel_types.iter().map(String::as_str).collect();
    let mut walk = DfsWalk::new(source_id, config);

    while let Some(entry) = walk.stack.pop() {
        if walk.must_stop() {
            break;
        }
        let Some((depth, first_visit)) = walk.reach(entry) else {
            continue;
        };
        if first_visit && walk.record(entry.node_id, depth) {
            break;
        }
        if depth < config.max_depth {
            let edges = outgoing(entry.node_id);
            walk.expand(&edges, entry.node_id, depth, &rel_filter);
        }
    }
    walk.results
}

/// Mutable state of one DFS run.
struct DfsWalk<'a> {
    config: &'a TraversalConfig,
    source_id: u64,
    results: Vec<TraversalResult>,
    /// Shallowest depth each reached node was expanded at. A depth-first
    /// walk can meet a node on a long path before a short one; under a
    /// `max_depth` bound the short one must still be expanded, or everything
    /// behind the node is lost.
    reached: FxHashMap<u64, u32>,
    /// Parent-pointer map: `target -> (parent, edge_id)`, written when the
    /// target is reached so it always describes the path `reached` measures.
    parent_map: FxHashMap<u64, (u64, u64)>,
    stack: Vec<DfsEntry>,
    /// Every node ever queued, the measure of the push-time bound (#906).
    queued: FxHashSet<u64>,
    /// Starts at the threshold so an already-expired deadline aborts on the
    /// first pop; otherwise the clock is only read every N pops.
    nodes_since_check: u32,
}

impl<'a> DfsWalk<'a> {
    fn new(source_id: u64, config: &'a TraversalConfig) -> Self {
        Self {
            config,
            source_id,
            results: Vec::new(),
            reached: FxHashMap::default(),
            parent_map: FxHashMap::default(),
            stack: vec![DfsEntry {
                node_id: source_id,
                via: None,
            }],
            queued: FxHashSet::default(),
            nodes_since_check: DEADLINE_CHECK_INTERVAL,
        }
    }

    /// Marks `entry` reached and returns `(depth, first_visit)`, or `None`
    /// when the node was already reached at this depth or a shallower one.
    ///
    /// A parent's depth only ever decreases, and a child's is its parent's
    /// plus one when written, so parent pointers strictly descend in depth
    /// and `reconstruct_path` always ends at the source.
    fn reach(&mut self, entry: DfsEntry) -> Option<(u32, bool)> {
        let depth = match entry.via {
            Some((parent, _)) => self.reached.get(&parent)? + 1,
            None => 0,
        };
        let earlier = self.reached.get(&entry.node_id).copied();
        if earlier.is_some_and(|seen| seen <= depth) {
            return None;
        }
        self.reached.insert(entry.node_id, depth);
        if let Some(via) = entry.via {
            self.parent_map.insert(entry.node_id, via);
        }
        Some((depth, earlier.is_none()))
    }

    /// Pop-time guards: the result limit, the deadline, and the visited-set
    /// bound (#906). A guard that fires returns the bounded result so far.
    fn must_stop(&mut self) -> bool {
        self.results.len() >= self.config.limit
            || deadline_reached(self.config.deadline, &mut self.nodes_since_check)
            || self.reached.len() >= MAX_VISITED_SIZE
    }

    /// Emits `node_id` when its depth is in range; returns `true` once the
    /// limit is reached.
    fn record(&mut self, node_id: u64, depth: u32) -> bool {
        if depth >= self.config.min_depth && depth > 0 {
            let path = reconstruct_path(node_id, self.source_id, &self.parent_map);
            self.results
                .push(TraversalResult::new(node_id, path, depth));
        }
        self.results.len() >= self.config.limit
    }

    fn expand<E: Borrow<GraphEdge>>(
        &mut self,
        edges: &[E],
        node_id: u64,
        depth: u32,
        rel_filter: &FxHashSet<&str>,
    ) {
        let mut frontier = DfsFrontier {
            stack: &mut self.stack,
            queued: &mut self.queued,
            max_pending: MAX_VISITED_SIZE,
        };
        expand_dfs_neighbors(
            edges,
            node_id,
            depth,
            rel_filter,
            &self.reached,
            &mut frontier,
        );
    }
}

/// Pushes rel-type-filtered neighbors onto the DFS stack, in reverse so the
/// first edge is popped first. A neighbor already reached at `depth + 1` or
/// shallower is skipped; one reached deeper is queued again.
///
/// Issue #906: bounds **push-time** growth. The pop-time `reached.len()`
/// guard does not, because DFS queues every neighbor at PUSH time while
/// `reached` only grows at POP time: a single high-out-degree hub would add
/// millions of entries in one expansion before that guard ever fires. Once
/// `frontier.queued` holds `frontier.max_pending` distinct nodes, no new
/// neighbor is queued. The bound counts nodes, not stack entries: a node
/// pending under several parents sits on the stack once per parent.
pub(super) fn expand_dfs_neighbors<E: Borrow<GraphEdge>>(
    edges: &[E],
    node_id: u64,
    depth: u32,
    rel_filter: &FxHashSet<&str>,
    reached: &FxHashMap<u64, u32>,
    frontier: &mut DfsFrontier<'_>,
) {
    for edge in edges.iter().rev().map(Borrow::borrow) {
        if frontier.queued.len() >= frontier.max_pending {
            break;
        }
        if !rel_filter.is_empty() && !rel_filter.contains(edge.label()) {
            continue;
        }
        if reached
            .get(&edge.target())
            .is_some_and(|&seen| seen <= depth + 1)
        {
            continue;
        }
        frontier.queued.insert(edge.target());
        frontier.stack.push(DfsEntry {
            node_id: edge.target(),
            via: Some((node_id, edge.id())),
        });
    }
}
