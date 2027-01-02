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
//! bound. This walk discovers the nodes breadth first instead, which reaches
//! each one through a fewest-hops path, keeps the tree of those discoveries,
//! and yields the tree in depth-first preorder. Every node within the bound
//! is reached once, at its fewest-hops depth, and expanded at most once.

use rustc_hash::FxHashSet;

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
    /// yields only those.
    pub max_nodes: usize,
}

/// A depth-first walk that reaches every node within
/// [`WalkBounds::max_depth`] hops of a source, each once, at its fewest-hops
/// depth.
///
/// [`Self::new`] reads the graph, breadth first, and keeps the edge that
/// discovered each node: together they form a tree of fewest-hops paths. The
/// iterator yields that tree in depth-first preorder, a node's children in
/// the order `outgoing` listed them, without reading the graph again. The
/// steps a caller takes before stopping are therefore a prefix of the whole
/// walk, but taking fewer does not make the pass read less: only the bounds
/// and `stop` do. The source is never a step.
#[derive(Debug)]
pub struct ShortestDepthFirst {
    /// The source, then every discovered node in breadth-first order, so the
    /// children of one node are contiguous.
    found: Vec<WalkStep>,
    /// Where the children of `found[i]` start; they end where those of
    /// `found[i + 1]` start. Shorter than `found` by the nodes the pass never
    /// expanded.
    first_child: Vec<usize>,
    /// Positions in `found` left to yield, the next one last.
    stack: Vec<usize>,
}

impl ShortestDepthFirst {
    /// Discovers the nodes within `bounds` of `source`.
    ///
    /// `outgoing(node)` lists `(target, edge_id)` for every edge out of
    /// `node` the walk may follow, so a caller filters edge labels there. It
    /// is called at most once per node. `stop()` is asked before every
    /// expansion; once it returns `true` the pass ends, and the walk yields
    /// the nodes discovered so far, each still at its fewest-hops depth.
    #[must_use]
    pub fn new<F, I, S>(source: u64, bounds: WalkBounds, mut outgoing: F, mut stop: S) -> Self
    where
        F: FnMut(u64) -> I,
        I: IntoIterator<Item = (u64, u64)>,
        S: FnMut() -> bool,
    {
        let mut walk = Self::at(source);
        let mut seen = FxHashSet::from_iter([source]);
        while let Some(&WalkStep { node, depth, .. }) = walk.found.get(walk.first_child.len()) {
            if depth >= bounds.max_depth || seen.len() >= bounds.max_nodes || stop() {
                break;
            }
            walk.first_child.push(walk.found.len());
            let room = bounds.max_nodes - seen.len();
            let discovered = outgoing(node)
                .into_iter()
                .filter(|&(target, _)| seen.insert(target))
                .take(room)
                .map(|(target, edge_id)| WalkStep {
                    node: target,
                    depth: depth + 1,
                    parent: node,
                    edge_id,
                });
            walk.found.extend(discovered);
        }
        walk.push_children(0);
        walk
    }

    /// How many nodes the walk discovered, the source left out.
    #[must_use]
    pub fn discovered(&self) -> usize {
        self.found.len() - 1
    }

    /// The most hops between the source and a node the walk discovered.
    #[must_use]
    pub fn deepest(&self) -> u32 {
        self.found.last().map_or(0, |last| last.depth)
    }

    /// The walk that has discovered only `source`.
    fn at(source: u64) -> Self {
        Self {
            found: vec![WalkStep {
                node: source,
                depth: 0,
                parent: source,
                edge_id: 0,
            }],
            first_child: Vec::new(),
            stack: Vec::new(),
        }
    }

    /// Queues the children of `found[position]`, the first one next.
    fn push_children(&mut self, position: usize) {
        let Some(&first) = self.first_child.get(position) else {
            return;
        };
        let end = self.first_child.get(position + 1);
        let end = end.copied().unwrap_or(self.found.len());
        self.stack.extend((first..end).rev());
    }
}

impl Iterator for ShortestDepthFirst {
    type Item = WalkStep;

    fn next(&mut self) -> Option<WalkStep> {
        let position = self.stack.pop()?;
        self.push_children(position);
        Some(self.found[position])
    }
}
