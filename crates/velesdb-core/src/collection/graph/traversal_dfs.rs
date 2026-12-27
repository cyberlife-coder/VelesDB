//! Depth-first traversal over a collection's graph.
//!
//! [`dfs_traverse`] walks a standalone [`EdgeStore`]; a collection's
//! `traverse_dfs_config` walks its sharded [`ConcurrentEdgeStore`] through
//! [`dfs_traverse_concurrent`]. Both run the [`dfs_traverse_with`] loop, so a
//! binding that holds a bare `EdgeStore` (the Python `GraphStore`) and a
//! collection answer a DFS identically. The walk itself is
//! [`ShortestDepthFirst`], which the WASM `GraphStore` runs too: there is one
//! depth-first walk.

use rustc_hash::{FxHashMap, FxHashSet};

use super::traversal::{deadline_reached, reconstruct_path, DEADLINE_CHECK_INTERVAL};
use super::{
    ConcurrentEdgeStore, EdgeStore, GraphEdge, TraversalConfig, TraversalResult, MAX_VISITED_SIZE,
};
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
    let rel_filter = &rel_filter(config);
    dfs_traverse_with(source_id, config, MAX_VISITED_SIZE, |node| {
        let edges = edge_store.get_outgoing(node).into_iter();
        edges.filter_map(move |edge| followed(edge, rel_filter))
    })
}

/// [`dfs_traverse`] over a collection's sharded edges, read where its BFS
/// reads them: from the CSR snapshot
/// ([`ConcurrentEdgeStore::traversal_snapshot`]), else from the shards, one
/// read lock per expanded node.
pub(crate) fn dfs_traverse_concurrent(
    edge_store: &ConcurrentEdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let rel_filter = &rel_filter(config);
    if let Some(snapshot) = edge_store.traversal_snapshot() {
        return dfs_traverse_with(source_id, config, MAX_VISITED_SIZE, |node| {
            snapshot.followed_edges(node, rel_filter)
        });
    }
    dfs_traverse_with(source_id, config, MAX_VISITED_SIZE, |node| {
        let edges = edge_store.get_outgoing(node).into_iter();
        edges.filter_map(move |edge| followed(&edge, rel_filter))
    })
}

/// The relationship types `config` follows, every one when empty.
fn rel_filter(config: &TraversalConfig) -> FxHashSet<&str> {
    config.rel_types.iter().map(String::as_str).collect()
}

/// `(target, edge_id)` of `edge` when `rel_filter` follows its label.
fn followed(edge: &GraphEdge, rel_filter: &FxHashSet<&str>) -> Option<(u64, u64)> {
    (rel_filter.is_empty() || rel_filter.contains(edge.label())).then(|| (edge.target(), edge.id()))
}

/// The DFS loop, over any source of a node's outgoing edges.
///
/// `edges_out` lists the `(target, edge_id)` the walk follows out of a node,
/// and is asked only when that node is expanded. At most `max_nodes` nodes,
/// the source included, are discovered; `usize::MAX` leaves `max_depth` the
/// only bound. A deadline that passes ends the discovery; the nodes
/// discovered by then are the partial result.
pub(crate) fn dfs_traverse_with<I, F>(
    source_id: u64,
    config: &TraversalConfig,
    max_nodes: usize,
    edges_out: F,
) -> Vec<TraversalResult>
where
    I: IntoIterator<Item = (u64, u64)>,
    F: FnMut(u64) -> I,
{
    if config.limit == 0 {
        return Vec::new();
    }
    // Starts at the threshold so an already-expired deadline stops the walk
    // at its first expansion; otherwise the clock is only read every N.
    let mut since_check = DEADLINE_CHECK_INTERVAL;
    let stop = || deadline_reached(config.deadline, &mut since_check);
    let bounds = WalkBounds {
        max_depth: config.max_depth,
        max_nodes,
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
