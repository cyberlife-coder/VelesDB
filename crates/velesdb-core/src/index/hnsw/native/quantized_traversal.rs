//! Codec-generic graph traversal for [`QuantizedPrecisionHnsw`].
//!
//! Walks down the upper layers with the exact distances and searches layer 0 with
//! the codec's compact ones (`RaBitQ` bits, SQ8 int8 L2).
//!
//! Separated from `quantized_precision.rs` to keep each file under 500 NLOC.

use super::csr_adjacency::NeighborSlice;
use super::distance::DistanceEngine;
use super::graph::PooledVisited;
use super::layer::NodeId;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Ordered distance wrapper for the traversal heaps.
///
/// Compares by distance only; [`TraversalCodec::Dist`] is totally ordered
/// (`Ord`), so the heaps stay coherent for every codec.
#[derive(Clone, Copy)]
pub(super) struct DistNode<T> {
    pub(super) dist: T,
    pub(super) node: NodeId,
}

impl<T: Ord> PartialEq for DistNode<T> {
    fn eq(&self, other: &Self) -> bool {
        self.dist == other.dist
    }
}

impl<T: Ord> Eq for DistNode<T> {}

impl<T: Ord> PartialOrd for DistNode<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: Ord> Ord for DistNode<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.dist.cmp(&other.dist)
    }
}

/// What a walk measures its distances with.
pub(super) struct Codes<'a, C: TraversalCodec> {
    pub(super) quantizer: &'a C::Quantizer,
    pub(super) store: &'a C::Store,
    pub(super) query: &'a C::Prepared,
}

impl<C: TraversalCodec> Codes<'_, C> {
    fn distance(&self, node: NodeId) -> Option<C::Dist> {
        C::distance(self.quantizer, self.store, self.query, node)
    }
}

/// The search of one layer: the nodes seen, those still to be expanded, and the
/// `width` best. It stops where the search by the vectors would: once no better node
/// is left to expand, or once `patience` nodes in a row led to none.
struct LayerSearch<'a, C: TraversalCodec> {
    codes: &'a Codes<'a, C>,
    width: usize,
    /// `0` for no limit.
    patience: usize,
    /// How many nodes in a row led to none better.
    idle: usize,
    visited: PooledVisited,
    candidates: BinaryHeap<Reverse<DistNode<C::Dist>>>,
    results: BinaryHeap<DistNode<C::Dist>>,
}

impl<'a, C: TraversalCodec> LayerSearch<'a, C> {
    /// `nodes` is how many the graph holds.
    fn new(codes: &'a Codes<'a, C>, (width, patience): (usize, usize), nodes: usize) -> Self {
        let room = width.min(nodes).saturating_add(1);
        Self {
            codes,
            width,
            patience,
            idle: 0,
            visited: PooledVisited::acquire(nodes),
            candidates: BinaryHeap::with_capacity(room),
            results: BinaryHeap::with_capacity(room),
        }
    }

    /// Whether a node at `dist` would be among the best.
    fn is_wanted(&self, dist: C::Dist) -> bool {
        self.results.len() < self.width || self.results.peek().is_none_or(|worst| dist < worst.dist)
    }

    /// Measures those of `nodes` not seen yet and keeps the ones wanted.
    fn see(&mut self, nodes: impl Iterator<Item = NodeId>) {
        self.idle += 1;
        for node in nodes {
            if !self.visited.insert(node) {
                continue;
            }
            let Some(dist) = self.codes.distance(node) else {
                continue;
            };
            if self.is_wanted(dist) {
                self.idle = 0;
                self.keep(DistNode { dist, node });
            }
        }
    }

    fn keep(&mut self, found: DistNode<C::Dist>) {
        self.candidates.push(Reverse(found));
        self.results.push(found);
        if self.results.len() > self.width {
            self.results.pop();
        }
    }

    /// The next node to expand, or `None` once the search is over.
    fn next(&mut self) -> Option<NodeId> {
        let Reverse(closest) = self.candidates.pop()?;
        let worst = self.results.peek()?.dist;
        let is_idle = self.patience > 0 && self.idle >= self.patience;
        let goes_on = closest.dist <= worst && !is_idle;
        (self.results.len() < self.width || goes_on).then_some(closest.node)
    }

    /// The best nodes, the best first.
    fn best(self) -> Vec<DistNode<C::Dist>> {
        self.results.into_sorted_vec()
    }
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// The `width` best nodes for `query` by the codec's distances, the best first:
    /// the base layer is searched as wide, from where the exact search
    /// enters it. The way down is short, and the codes lead it astray more often.
    pub(super) fn search_layer_quantized(
        &self,
        query: &[f32],
        codes: &Codes<'_, C>,
        width: usize,
    ) -> Vec<DistNode<C::Dist>> {
        let Some(entries) = self.inner.base_entry_points(query, 1) else {
            return Vec::new();
        };
        let limits = (width, self.inner.stagnation_limit);
        let mut search = LayerSearch::new(codes, limits, self.inner.len());
        search.see(entries.into_iter());
        self.inner.refresh_base_csr();
        self.inner.with_layers_read(|layers| {
            let links = layers[0].csr_snapshot();
            while let Some(node) = search.next() {
                let see = |nodes: NeighborSlice<'_>| search.see(nodes.iter());
                layers[0].with_neighbors_resolved(node, links.as_deref(), see);
            }
        });
        search.best()
    }
}

#[cfg(test)]
#[path = "quantized_traversal_tests.rs"]
mod tests;
