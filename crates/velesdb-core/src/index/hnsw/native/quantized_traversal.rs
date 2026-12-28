//! Codec-generic graph traversal for [`QuantizedPrecisionHnsw`].
//!
//! Walks down the upper layers and searches layer 0 with the codec's compact
//! distances (`RaBitQ` XOR + popcount, SQ8 int8 L2).
//!
//! Separated from `quantized_precision.rs` to keep each file under 500 NLOC.

use super::distance::DistanceEngine;
use super::graph::{EntryPoints, PooledVisited, NO_ENTRY_POINT};
use super::layer::NodeId;
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use crate::distance::DistanceMetric;
use smallvec::smallvec;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::Ordering;

/// Ordered distance wrapper for the traversal heaps.
///
/// Compares by distance only; [`TraversalCodec::Dist`] is totally ordered
/// (`Ord`), so the heaps stay coherent for every codec.
#[derive(Clone, Copy)]
struct DistNode<T> {
    dist: T,
    node: NodeId,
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
/// `width` best.
struct LayerSearch<'a, C: TraversalCodec> {
    codes: &'a Codes<'a, C>,
    width: usize,
    visited: PooledVisited,
    candidates: BinaryHeap<Reverse<DistNode<C::Dist>>>,
    results: BinaryHeap<DistNode<C::Dist>>,
}

impl<'a, C: TraversalCodec> LayerSearch<'a, C> {
    /// `nodes` is how many the graph holds.
    fn new(codes: &'a Codes<'a, C>, width: usize, nodes: usize) -> Self {
        Self {
            codes,
            width,
            visited: PooledVisited::acquire(nodes),
            candidates: BinaryHeap::new(),
            results: BinaryHeap::new(),
        }
    }

    /// Whether a node at `dist` would be among the best.
    fn is_wanted(&self, dist: C::Dist) -> bool {
        self.results.len() < self.width || self.results.peek().is_none_or(|worst| dist < worst.dist)
    }

    /// Measures those of `nodes` not seen yet and keeps the ones wanted.
    fn see(&mut self, nodes: &[NodeId]) {
        for &node in nodes {
            if !self.visited.insert(node) {
                continue;
            }
            let Some(dist) = self.codes.distance(node) else {
                continue;
            };
            if self.is_wanted(dist) {
                let found = DistNode { dist, node };
                self.candidates.push(Reverse(found));
                self.results.push(found);
                if self.results.len() > self.width {
                    self.results.pop();
                }
            }
        }
    }

    /// The next node to expand, or `None` once no better one can be reached.
    fn next(&mut self) -> Option<NodeId> {
        let Reverse(closest) = self.candidates.pop()?;
        let worst = self.results.peek()?.dist;
        (self.results.len() < self.width || closest.dist <= worst).then_some(closest.node)
    }

    /// The `count` best nodes, the best first.
    fn best(self, count: usize) -> Vec<NodeId> {
        let mut best = self.results.into_vec();
        best.sort_unstable();
        best.truncate(count);
        best.into_iter().map(|found| found.node).collect()
    }
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// The `k` best nodes for `query` by the codec's distances, the best first:
    /// layer 0 is searched `ef_search` wide.
    pub(super) fn search_layer_quantized(
        &self,
        query: &[f32],
        codes: &Codes<'_, C>,
        k: usize,
        ef_search: usize,
    ) -> Vec<NodeId> {
        let Some(entries) = self.entries(query, codes) else {
            return Vec::new();
        };
        self.expand_layer(codes, &entries, 0, ef_search.max(k))
            .best(k)
    }

    /// The nodes layer 0 is entered by, `None` when there is none. Under
    /// `DotProduct` they are those of the exact search, since a code does not say
    /// how near a row lies in space; under another metric the codes lead down.
    fn entries(&self, query: &[f32], codes: &Codes<'_, C>) -> Option<EntryPoints> {
        if self.inner.distance.metric() == DistanceMetric::DotProduct {
            return self.inner.base_entry_points(query, 1);
        }
        let entry = self.inner.entry_point.load(Ordering::Acquire);
        let upper = (1..=self.inner.max_layer.load(Ordering::Relaxed)).rev();
        let nearest = |entries: EntryPoints, layer| {
            let found = self.expand_layer(codes, &entries, layer, 1).best(1);
            found.into_iter().collect()
        };
        (entry != NO_ENTRY_POINT).then(|| upper.fold(smallvec![entry], nearest))
    }

    /// Searches `layer` from `entries`, `width` wide.
    fn expand_layer<'a>(
        &self,
        codes: &'a Codes<'a, C>,
        entries: &[NodeId],
        layer: usize,
        width: usize,
    ) -> LayerSearch<'a, C> {
        let mut search = LayerSearch::new(codes, width, self.inner.len());
        search.see(entries);
        while let Some(node) = search.next() {
            // The guard is taken at every hop, so that a writer can land
            // between two of them.
            self.inner.with_layers_read(|layers| {
                layers[layer].with_neighbors(node, |neighbors| search.see(neighbors))
            });
        }
        search
    }
}

#[cfg(test)]
#[path = "quantized_traversal_tests.rs"]
mod tests;
