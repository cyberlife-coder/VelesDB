//! The depth-first graph walk every DFS surface runs, free of storage.
//!
//! [`ShortestDepthFirst`] reads a graph only through a closure that lists a
//! node's outgoing edges, so it runs over a collection's sharded edge store
//! (`collection::graph::dfs_traverse`, `persistence` builds) and over the
//! WASM `GraphStore`, which has no `persistence` feature, alike.
//!
//! A plain visit-once DFS under a depth bound loses nodes: it can meet a node
//! first on a long path, at the bound, never expand it, and then skip the
//! short path into it as already visited. Re-expanding a node every time a
//! shorter path reaches it fixes that at a cost that grows with the depth
//! bound. This walk measures each node's fewest-hops depth first, with one
//! bounded breadth-first pass, then walks depth first over the edges that go
//! exactly one level deeper. Every node within the bound is reached once, at
//! its fewest-hops depth, through a fewest-hops path; each node is expanded
//! at most twice, once per pass.

use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;

/// One node a [`ShortestDepthFirst`] walk reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkStep {
    /// The node reached.
    pub node: u64,
    /// The fewest hops from the source to `node`.
    pub depth: u32,
    /// The node one hop shallower that the walk reached `node` from.
    pub parent: u64,
    /// The id of the edge `parent -> node` the walk followed.
    pub edge_id: u64,
}

/// The bounds of a [`ShortestDepthFirst`] walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkBounds {
    /// Nodes deeper than this many hops are not reached.
    pub max_depth: u32,
    /// The most distinct nodes, the source included, the walk discovers.
    /// Once it holds this many, the breadth-first pass stops and the walk
    /// reaches only those.
    pub max_nodes: usize,
}

/// A depth-first walk that reaches every node within
/// [`WalkBounds::max_depth`] hops of a source, each once, at its fewest-hops
/// depth.
///
/// The first call to `next` runs a breadth-first pass that records the
/// fewest-hops depth of every node within the bounds. The walk then goes
/// depth first, in the order `outgoing` lists a node's edges, along the edges
/// that lead exactly one level deeper. A node is yielded the first time the
/// walk reaches it, so the yielded order is a depth-first preorder of those
/// edges, and the steps a caller takes before stopping are a prefix of the
/// whole walk. The source is never a step.
///
/// `outgoing(node)` lists `(target, edge_id)` for every edge out of `node`
/// the walk may follow, so a caller filters edge labels there. It is called
/// at most twice per node, once in each pass. `stop()` is asked before every
/// expansion; once it returns `true` the walk ends, and a stop during the
/// breadth-first pass ends it before its first step.
pub struct ShortestDepthFirst<F, S> {
    outgoing: F,
    stop: S,
    source: u64,
    bounds: WalkBounds,
    /// Fewest-hops depth of every discovered node; empty until measured.
    depth_of: FxHashMap<u64, u32>,
    /// Nodes already pushed, so a node is a step once.
    claimed: FxHashSet<u64>,
    stack: Vec<WalkStep>,
    /// The node whose children are pushed on the next call, so the last step
    /// a caller takes is never expanded for nothing.
    to_expand: Option<(u64, u32)>,
    measured: bool,
    stopped: bool,
}

impl<F, I, S> ShortestDepthFirst<F, S>
where
    F: FnMut(u64) -> I,
    I: IntoIterator<Item = (u64, u64)>,
    S: FnMut() -> bool,
{
    /// Prepares a walk from `source`; nothing is read before the first
    /// `next`.
    #[must_use]
    pub fn new(source: u64, bounds: WalkBounds, outgoing: F, stop: S) -> Self {
        Self {
            outgoing,
            stop,
            source,
            bounds,
            depth_of: FxHashMap::default(),
            claimed: FxHashSet::default(),
            stack: Vec::new(),
            to_expand: Some((source, 0)),
            measured: false,
            stopped: false,
        }
    }

    /// Asks `stop` once, and remembers a `true`.
    fn halted(&mut self) -> bool {
        self.stopped = self.stopped || (self.stop)();
        self.stopped
    }

    /// The breadth-first pass: the fewest-hops depth of every node within
    /// the bounds.
    fn measure(&mut self) {
        self.measured = true;
        self.depth_of.insert(self.source, 0);
        let mut queue = VecDeque::from([(self.source, 0u32)]);
        while let Some((node, depth)) = queue.pop_front() {
            if depth >= self.bounds.max_depth || self.halted() {
                return;
            }
            for (target, _) in (self.outgoing)(node) {
                if self.depth_of.len() >= self.bounds.max_nodes {
                    return;
                }
                self.depth_of.entry(target).or_insert_with(|| {
                    queue.push_back((target, depth + 1));
                    depth + 1
                });
            }
        }
    }

    /// Pushes the unclaimed children of `node` one level deeper, so the
    /// first edge is popped first and, of two edges into one child, the
    /// first is the one followed.
    fn expand(&mut self, node: u64, depth: u32) {
        if depth >= self.bounds.max_depth {
            return;
        }
        let first = self.stack.len();
        for (target, edge_id) in (self.outgoing)(node) {
            let one_deeper = self.depth_of.get(&target) == Some(&(depth + 1));
            if one_deeper && self.claimed.insert(target) {
                self.stack.push(WalkStep {
                    node: target,
                    depth: depth + 1,
                    parent: node,
                    edge_id,
                });
            }
        }
        self.stack[first..].reverse();
    }
}

impl<F, I, S> Iterator for ShortestDepthFirst<F, S>
where
    F: FnMut(u64) -> I,
    I: IntoIterator<Item = (u64, u64)>,
    S: FnMut() -> bool,
{
    type Item = WalkStep;

    fn next(&mut self) -> Option<WalkStep> {
        if !self.measured {
            self.measure();
        }
        if let Some((node, depth)) = self.to_expand.take() {
            if self.halted() {
                self.stack.clear();
                return None;
            }
            self.expand(node, depth);
        }
        let step = self.stack.pop()?;
        self.to_expand = Some((step.node, step.depth));
        Some(step)
    }
}
