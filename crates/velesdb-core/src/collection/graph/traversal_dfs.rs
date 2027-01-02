//! Depth-first traversal over a graph.
//!
//! [`dfs_traverse`] walks a standalone [`EdgeStore`], and a collection its own
//! edges, through [`depth_first`]: both answer alike. The walk itself is
//! [`ShortestDepthFirst`], which the WASM `GraphStore` runs too: there is one
//! depth-first walk.

use rustc_hash::FxHashMap;

use super::breadth_first::{followed_types, outgoing, Walked};
use super::traversal::{deadline_reached, reconstruct_path, DEADLINE_CHECK_INTERVAL};
use super::{EdgeStore, TraversalConfig, TraversalResult, MAX_VISITED_SIZE};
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
/// `deadline` ends that early. At most [`MAX_VISITED_SIZE`] nodes, the source
/// included, are discovered.
#[must_use]
pub fn dfs_traverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let types = &followed_types(config);
    let edges = |node| outgoing(edge_store, node, types);
    until_deadline(source_id, config, MAX_VISITED_SIZE, edges)
}

/// [`depth_first`] within `max_nodes`, its source included, and the depth and
/// the deadline of `config`.
pub(crate) fn until_deadline<I>(
    source_id: u64,
    config: &TraversalConfig,
    max_nodes: usize,
    edges: impl FnMut(u64) -> I,
) -> Vec<TraversalResult>
where
    I: IntoIterator<Item = (u64, u64)>,
{
    let bounds = WalkBounds {
        max_depth: config.max_depth,
        max_nodes,
    };
    // At the threshold, so that a deadline already passed is seen at once.
    let mut since_check = DEADLINE_CHECK_INTERVAL;
    let stop = || deadline_reached(config.deadline, &mut since_check);
    depth_first(source_id, config, bounds, edges, stop).0
}

/// The depth-first walk from `source_id`, over any source of a node's edges.
///
/// `edges(node)` lists the `(target, edge_id)` the walk follows out of `node`
/// and is asked only when that node is expanded; `bounds` are the walk's own.
/// Once `stop()` answers `true`, the nodes discovered by then are the walk.
pub(crate) fn depth_first<I>(
    source_id: u64,
    config: &TraversalConfig,
    bounds: WalkBounds,
    edges: impl FnMut(u64) -> I,
    stop: impl FnMut() -> bool,
) -> (Vec<TraversalResult>, Walked)
where
    I: IntoIterator<Item = (u64, u64)>,
{
    if config.limit == 0 {
        return (Vec::new(), Walked::default());
    }
    let walk = ShortestDepthFirst::new(source_id, bounds, edges, stop);
    let walked = Walked {
        reached: walk.discovered(),
        deepest: walk.deepest(),
    };
    let mut parent_map: FxHashMap<u64, (u64, u64)> = FxHashMap::default();
    let mut results = Vec::new();
    for step in walk {
        parent_map.insert(step.node, (step.parent, step.edge_id));
        if step.depth >= config.min_depth {
            let path = reconstruct_path(step.node, source_id, &parent_map);
            results.push(TraversalResult::new(step.node, path, step.depth));
            if results.len() >= config.limit {
                break;
            }
        }
    }
    (results, walked)
}
