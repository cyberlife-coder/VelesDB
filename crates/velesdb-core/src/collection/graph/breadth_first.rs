//! The breadth-first traversals. All of them are one walk, [`breadth_first`],
//! over a closure that lists the edges it may follow out of a node: outgoing
//! or incoming ones, or both, from an [`EdgeStore`], a [`CsrSnapshot`] or the
//! shards of a collection.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use super::csr_snapshot::{CsrSnapshot, EdgePredicate};
use super::traversal::{deadline_reached, reconstruct_path, DEADLINE_CHECK_INTERVAL};
use super::{EdgeStore, GraphEdge, TraversalConfig, TraversalResult};
use crate::graph_walk::WalkBounds;

/// How far a walk went, its sources left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Walked {
    /// How many nodes it reached, those above `min_depth` included.
    pub(crate) reached: usize,
    /// The most hops between a source and a node it reached.
    pub(crate) deepest: u32,
}

/// The fewest-hops paths out of one source.
struct Tree {
    source: u64,
    /// Each node reached, with the node and the edge it was reached through.
    reached_by: FxHashMap<u64, (u64, u64)>,
}

/// A node the walk has reached and not expanded yet.
struct Waiting {
    tree: usize,
    node: u64,
    depth: u32,
}

struct Walk<'c> {
    config: &'c TraversalConfig,
    bounds: WalkBounds,
    trees: Vec<Tree>,
    queue: VecDeque<Waiting>,
    results: Vec<TraversalResult>,
    walked: Walked,
}

impl<'c> Walk<'c> {
    fn new(sources: &[u64], config: &'c TraversalConfig, bounds: WalkBounds) -> Self {
        let trees = sources.iter().map(|&source| Tree {
            source,
            reached_by: FxHashMap::default(),
        });
        let first = sources.iter().enumerate().map(|(tree, &node)| Waiting {
            tree,
            node,
            depth: 0,
        });
        Self {
            config,
            bounds,
            trees: trees.collect(),
            queue: first.collect(),
            results: Vec::new(),
            walked: Walked::default(),
        }
    }

    fn is_over(&self) -> bool {
        self.results.len() >= self.config.limit
            || self.trees.len() + self.walked.reached >= self.bounds.max_nodes
    }

    /// Reaches `target` through `edge_id`, unless its tree already holds it.
    #[inline]
    fn reach(&mut self, from: &Waiting, target: u64, edge_id: u64) {
        let depth = from.depth + 1;
        let tree = &mut self.trees[from.tree];
        if target == tree.source || tree.reached_by.contains_key(&target) {
            return;
        }
        tree.reached_by.insert(target, (from.node, edge_id));
        self.walked.reached += 1;
        self.walked.deepest = depth;
        if depth >= self.config.min_depth {
            let path = reconstruct_path(target, tree.source, &tree.reached_by);
            self.results.push(TraversalResult::new(target, path, depth));
        }
        if depth < self.bounds.max_depth {
            self.queue.push_back(Waiting {
                tree: from.tree,
                node: target,
                depth,
            });
        }
    }
}

/// Reaches the nodes around each of `sources`, each once per source, through a
/// fewest-hops path: the nearest first, and at equal distance in the order of
/// the sources.
///
/// `config` says which of them are results, and how many end the walk.
/// `edges(node)` lists the `(target, edge_id)` to follow out of `node` and is
/// asked once per node and source; `bounds` are the walk's own, its sources
/// counted in `max_nodes`. `stop()` is asked before each node is expanded, and
/// what was reached by then is returned once it answers `true`.
pub(crate) fn breadth_first<I>(
    sources: &[u64],
    config: &TraversalConfig,
    bounds: WalkBounds,
    mut edges: impl FnMut(u64) -> I,
    mut stop: impl FnMut() -> bool,
) -> (Vec<TraversalResult>, Walked)
where
    I: IntoIterator<Item = (u64, u64)>,
{
    let mut walk = Walk::new(sources, config, bounds);
    if bounds.max_depth == 0 {
        return (walk.results, walk.walked);
    }
    while let Some(from) = walk.queue.pop_front() {
        if walk.is_over() || stop() {
            break;
        }
        for (target, edge_id) in edges(from.node) {
            if walk.is_over() {
                break;
            }
            walk.reach(&from, target, edge_id);
        }
    }
    (walk.results, walk.walked)
}

/// [`breadth_first`] from one source, within `config` alone.
fn within_config<I>(
    source_id: u64,
    config: &TraversalConfig,
    edges: impl FnMut(u64) -> I,
) -> Vec<TraversalResult>
where
    I: IntoIterator<Item = (u64, u64)>,
{
    let bounds = WalkBounds {
        max_depth: config.max_depth,
        max_nodes: usize::MAX,
    };
    // At the threshold, so that a deadline already passed is seen at once.
    let mut since_check = DEADLINE_CHECK_INTERVAL;
    let stop = || deadline_reached(config.deadline, &mut since_check);
    breadth_first(&[source_id], config, bounds, edges, stop).0
}

/// The relationship types `config` follows, every one when empty.
pub(crate) fn followed_types(config: &TraversalConfig) -> FxHashSet<&str> {
    config.rel_types.iter().map(String::as_str).collect()
}

/// `edge`, seen from the node at its other end than `node_at`.
fn followed(
    edge: &GraphEdge,
    types: &FxHashSet<&str>,
    node_at: fn(&GraphEdge) -> u64,
) -> Option<(u64, u64)> {
    (types.is_empty() || types.contains(edge.label())).then(|| (node_at(edge), edge.id()))
}

/// The edges out of `node` with one of `types`.
pub(super) fn outgoing<'a>(
    store: &'a EdgeStore,
    node: u64,
    types: &'a FxHashSet<&'a str>,
) -> impl Iterator<Item = (u64, u64)> + 'a {
    let saved = store.csr_snapshot();
    let live = saved.is_none().then(|| store.get_outgoing(node));
    let live = live.into_iter().flatten();
    saved
        .map(|saved| saved.followed_edges(node, types))
        .into_iter()
        .flatten()
        .chain(live.filter_map(move |edge| followed(edge, types, GraphEdge::target)))
}

/// The edges into `node` with one of `types`.
fn incoming<'a>(
    store: &'a EdgeStore,
    node: u64,
    types: &'a FxHashSet<&'a str>,
) -> impl Iterator<Item = (u64, u64)> + 'a {
    let edges = store.get_incoming(node).into_iter();
    edges.filter_map(move |edge| followed(edge, types, GraphEdge::source))
}

/// The nodes reached from `source_id` along the edges, nearest first.
///
/// `config` gives the range of depths, the relationship types and how many
/// results end the traversal. Each node is a result once, with a fewest-hops
/// path; the source never is. A `deadline` that passes ends it with what was
/// reached by then.
#[must_use]
pub fn bfs_traverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let types = &followed_types(config);
    within_config(source_id, config, |node| outgoing(edge_store, node, types))
}

/// [`bfs_traverse`] against the edges: the nodes that reach `source_id`.
#[must_use]
pub fn bfs_traverse_reverse(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let types = &followed_types(config);
    within_config(source_id, config, |node| incoming(edge_store, node, types))
}

/// [`bfs_traverse`] whatever way the edges point, as `-[]-` in `MATCH`: a path
/// may follow one edge along its direction and the next against it.
#[must_use]
pub fn bfs_traverse_both(
    edge_store: &EdgeStore,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let types = &followed_types(config);
    within_config(source_id, config, |node| {
        outgoing(edge_store, node, types).chain(incoming(edge_store, node, types))
    })
}

/// [`bfs_traverse`] over a [`CsrSnapshot`].
#[must_use]
pub fn bfs_traverse_csr(
    snapshot: &CsrSnapshot,
    source_id: u64,
    config: &TraversalConfig,
) -> Vec<TraversalResult> {
    let types = &followed_types(config);
    within_config(source_id, config, |node| {
        snapshot.followed_edges(node, types)
    })
}

/// [`bfs_traverse`] over the edges of a [`CsrSnapshot`] that `predicate`
/// matches, which stands for the relationship types of `config`.
#[must_use]
pub fn bfs_traverse_csr_filtered<P: EdgePredicate>(
    snapshot: &CsrSnapshot,
    source_id: u64,
    config: &TraversalConfig,
    predicate: &P,
) -> Vec<TraversalResult> {
    within_config(source_id, config, |node| {
        let edges = snapshot.neighbors_filtered(node, predicate);
        edges.map(|(target, edge_id, _)| (target, edge_id))
    })
}

#[cfg(test)]
#[path = "breadth_first_tests.rs"]
mod tests;
