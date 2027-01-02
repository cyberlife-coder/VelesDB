//! The traversals of a collection's graph, under its guard rails.
//!
//! A traversal is bounded as `MATCH` is, by the limits of the collection
//! ([`QueryLimits`](crate::guardrails::QueryLimits)), and refused with the same
//! errors (`VELES-027`): one that reaches a node deeper than `max_depth`, more
//! nodes than `max_cardinality`, or runs for `timeout_ms`. It never returns a
//! part of its answer without saying so.

use std::sync::Arc;
use std::time::Instant;

use arc_swap::Guard;
use rustc_hash::FxHashSet;

use crate::collection::graph::breadth_first::{breadth_first, followed_types, Walked};
use crate::collection::graph::traversal_dfs::depth_first;
use crate::collection::graph::{
    ConcurrentEdgeStore, CsrSnapshot, TraversalConfig, TraversalResult,
};
use crate::collection::types::Collection;
use crate::error::Result;
use crate::graph_walk::WalkBounds;
use crate::guardrails::{GuardRailViolation, QueryContext};

/// How many nodes are expanded between two looks at the clock.
const CLOCK_EVERY: u32 = 1024;

/// What one traversal may spend.
struct Rails<'c> {
    query: QueryContext,
    config: &'c TraversalConfig,
}

impl Rails<'_> {
    /// One depth and one node past the limits: that is how a walk that goes
    /// past them is told from one that ends there.
    fn bounds(&self, sources: usize) -> WalkBounds {
        let limits = &self.query.limits;
        WalkBounds {
            max_depth: self
                .config
                .max_depth
                .min(limits.max_depth.saturating_add(1)),
            max_nodes: limits.max_cardinality.saturating_add(1 + sources),
        }
    }

    /// Whether the time is up: the collection's, or the caller's.
    fn check_time(&self) -> std::result::Result<(), GuardRailViolation> {
        self.query.check_timeout()?;
        self.query.check_deadline(self.config.deadline)
    }

    /// Runs `walk`, which ends early once the function it is given answers
    /// `true`, and refuses its answer if it went past a limit.
    fn run(
        &self,
        walk: impl FnOnce(&mut dyn FnMut() -> bool) -> (Vec<TraversalResult>, Walked),
    ) -> Result<Vec<TraversalResult>> {
        let mut in_time = Ok(());
        // Full, so that a time already up is seen before the first node.
        let mut since = CLOCK_EVERY;
        let (results, walked) = walk(&mut || {
            since += 1;
            if since < CLOCK_EVERY {
                return false;
            }
            since = 0;
            in_time = self.check_time();
            in_time.is_err()
        });
        in_time?;
        self.query.check_depth(walked.deepest)?;
        self.query.check_cardinality(walked.reached)?;
        self.check_time()?;
        Ok(results)
    }
}

/// The edges a traversal follows.
struct Edges<'c> {
    /// The snapshot of the graph, unless writes have made it stale.
    saved: Option<Guard<Arc<CsrSnapshot>>>,
    shards: &'c ConcurrentEdgeStore,
    types: FxHashSet<&'c str>,
}

impl Edges<'_> {
    /// The `(target, edge_id)` of each edge out of `node`.
    fn out_of(&self, node: u64) -> impl Iterator<Item = (u64, u64)> + '_ {
        let saved = self.saved.as_ref();
        let live = saved
            .is_none()
            .then(|| self.shards.followed_edges(node, &self.types));
        saved
            .map(|saved| saved.followed_edges(node, &self.types))
            .into_iter()
            .flatten()
            .chain(live.into_iter().flatten())
    }
}

impl Collection {
    /// The nodes around `source_id`, nearest first, as `config` asks.
    ///
    /// # Errors
    ///
    /// `VELES-027` when the traversal goes past a limit of the collection or
    /// the deadline of `config` (module doc).
    pub fn traverse_bfs_config(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.traverse_around(&[source_id], config)
    }

    /// The nodes around each of `start_nodes`, nearest first and at equal
    /// distance in the order of `start_nodes`. A node near two of them is a
    /// result for each; a start node given twice counts once.
    ///
    /// # Errors
    ///
    /// As [`Self::traverse_bfs_config`], the limits being those of the whole
    /// call.
    pub fn traverse_bfs_parallel(
        &self,
        start_nodes: &[u64],
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        let mut seen = FxHashSet::default();
        let sources = start_nodes
            .iter()
            .copied()
            .filter(|&node| seen.insert(node));
        self.traverse_around(&sources.collect::<Vec<_>>(), config)
    }

    fn traverse_around(
        &self,
        sources: &[u64],
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.traverse(config, |rails, edges, stop| {
            let bounds = rails.bounds(sources.len());
            breadth_first(sources, config, bounds, |node| edges.out_of(node), stop)
        })
    }

    /// The nodes [`Self::traverse_bfs_config`] reaches, at the same depths, in
    /// depth-first order. All those within `max_depth` are discovered before
    /// the first result, whatever the `limit` of `config`.
    ///
    /// # Errors
    ///
    /// As [`Self::traverse_bfs_config`].
    pub fn traverse_dfs_config(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.traverse(config, |rails, edges, stop| {
            let bounds = rails.bounds(1);
            depth_first(source_id, config, bounds, |node| edges.out_of(node), stop)
        })
    }

    /// Runs `walk` under the rails of this collection, and records it.
    fn traverse(
        &self,
        config: &TraversalConfig,
        walk: impl FnOnce(
            &Rails<'_>,
            &Edges<'_>,
            &mut dyn FnMut() -> bool,
        ) -> (Vec<TraversalResult>, Walked),
    ) -> Result<Vec<TraversalResult>> {
        let started = Instant::now();
        let edge_store = &self.graph.edge_store;
        let edges = Edges {
            saved: edge_store.traversal_snapshot(),
            shards: edge_store,
            types: followed_types(config),
        };
        let rails = Rails {
            query: self.runtime.guard_rails.create_context(),
            config,
        };
        let results = rails.run(|stop| walk(&rails, &edges, stop));
        let found = results.as_ref().map_or(0, Vec::len);
        edge_store
            .metrics()
            .record_traversal(started.elapsed(), found as u64);
        results
    }
}
