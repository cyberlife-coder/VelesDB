//! Depth-first traversal over a collection's graph.
//!
//! [`dfs_traverse`] walks a standalone [`EdgeStore`]; a collection's
//! `traverse_dfs_config` walks its sharded
//! [`ConcurrentEdgeStore`](super::ConcurrentEdgeStore) through the same
//! [`dfs_traverse_with`] loop, so a binding that holds a bare `EdgeStore`
//! (the Python `GraphStore`) and a collection answer a DFS identically. The
//! walk itself is [`ShortestDepthFirst`], which the WASM `GraphStore` runs
//! too: there is one depth-first walk.

use std::borrow::Borrow;

use rustc_hash::{FxHashMap, FxHashSet};

use super::traversal::{deadline_reached, reconstruct_path, DEADLINE_CHECK_INTERVAL};
use super::{EdgeStore, GraphEdge, TraversalConfig, TraversalResult, MAX_VISITED_SIZE};
use crate::graph_walk::{ShortestDepthFirst, WalkBounds};

/// Performs an iterative DFS from `source_id` over a standalone [`EdgeStore`].
///
/// One result per node within `max_depth` hops, in depth-first order, each
/// at its fewest-hops depth with a fewest-hops edge-ID path from
/// `source_id`; the source itself is never a result, and a node with two
/// edges into it is one result. The results a `limit` keeps are the first
/// ones of the unlimited walk. `limit` does not bound what the walk reads:
/// the `max_depth` neighbourhood is discovered, each node's edges listed at
/// most once, before the first result (see [`ShortestDepthFirst`]), and only
/// `deadline` ends that early. `config.min_depth`, `max_depth`,
/// `limit`, `rel_types` and `deadline` are honoured as by a collection's
/// `traverse_dfs_config`, which runs the same loop, and at most
/// [`MAX_VISITED_SIZE`] nodes, the source included, are discovered.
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
/// both work without an extra copy. A deadline that passes ends the
/// discovery; the nodes discovered by then are the partial result.
pub(crate) fn dfs_traverse_with<E, F>(
    source_id: u64,
    config: &TraversalConfig,
    mut outgoing: F,
) -> Vec<TraversalResult>
where
    E: Borrow<GraphEdge>,
    F: FnMut(u64) -> Vec<E>,
{
    if config.limit == 0 {
        return Vec::new();
    }
    let rel_filter: FxHashSet<&str> = config.rel_types.iter().map(String::as_str).collect();
    let followed = |edge: &E| {
        let edge: &GraphEdge = edge.borrow();
        rel_filter.is_empty() || rel_filter.contains(edge.label())
    };
    let edges_out = |node| {
        outgoing(node).into_iter().filter(followed).map(|edge| {
            let edge: &GraphEdge = edge.borrow();
            (edge.target(), edge.id())
        })
    };
    // Starts at the threshold so an already-expired deadline stops the walk
    // at its first expansion; otherwise the clock is only read every N.
    let mut since_check = DEADLINE_CHECK_INTERVAL;
    let stop = || deadline_reached(config.deadline, &mut since_check);
    let bounds = WalkBounds {
        max_depth: config.max_depth,
        max_nodes: MAX_VISITED_SIZE,
    };

    let mut parent_map: FxHashMap<u64, (u64, u64)> = FxHashMap::default();
    let mut results = Vec::new();
    for step in ShortestDepthFirst::new(source_id, bounds, edges_out, stop) {
        parent_map.insert(step.node, (step.parent, step.edge_id));
        if step.depth >= config.min_depth {
            let path = reconstruct_path(step.node, source_id, &parent_map);
            results.push(TraversalResult::new(step.node, path, step.depth));
            if results.len() >= config.limit {
                break;
            }
        }
    }
    results
}
