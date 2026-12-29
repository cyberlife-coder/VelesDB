//! Where a search enters the base layer: the walk down the upper ones, and the
//! nodes added to what it finds.
//!
//! One node is taken down from layer to layer, the nearest to the query.
//!
//! Under `DotProduct` that walk stops at a long row whose links lead to nothing
//! better: each layer is searched [`BY_PRODUCT`] wide instead, and the best rows
//! found are where the next layer is entered. It also says nothing of a group at
//! right angles to the rows it stands on: all their products with a query of that
//! group are zero, and no step is a better one. So a second walk, narrower
//! ([`IN_SPACE`]), goes down by nearness in space, and the rows it ends at enter
//! the base layer with the others. Walks of an inner-product graph by both
//! measures are those of ip-NSW+ (Liu et al., 2019).

use super::super::distance::{DistanceEngine, InSpace};
use super::super::layer::NodeId;
use super::search_state::LayerWalk;
use super::{NativeHnsw, NO_ENTRY_POINT};
use crate::distance::DistanceMetric;
use smallvec::{smallvec, SmallVec};
use std::sync::atomic::Ordering;

/// How many nodes a walk keeps in each layer.
struct Breadth {
    width: usize,
    /// How many of them the next layer is entered by.
    entries: usize,
}

/// The walk to the rows of best inner product.
const BY_PRODUCT: Breadth = Breadth {
    width: 32,
    entries: 8,
};

/// The walk to the rows nearest in space.
const IN_SPACE: Breadth = Breadth {
    width: 16,
    entries: 4,
};

/// The most random probes a search adds.
const MAX_PROBES: usize = 3;

/// The nodes a layer is entered by.
pub(in crate::index::hnsw::native) type EntryPoints =
    SmallVec<[NodeId; BY_PRODUCT.entries + IN_SPACE.entries + MAX_PROBES]>;

impl<D: DistanceEngine> NativeHnsw<D> {
    /// The nodes the base layer is entered by for `query`, `num_probes` - 1 of
    /// them random, or `None` when the graph holds no node.
    pub(in crate::index::hnsw::native) fn base_entry_points(
        &self,
        query: &[f32],
        num_probes: usize,
    ) -> Option<EntryPoints> {
        let entry = self.entry_point.load(Ordering::Acquire);
        let count = self.count.load(Ordering::Relaxed);
        if entry == NO_ENTRY_POINT || count == 0 {
            return None;
        }
        let mut entries = self.descend(query, entry);
        if self.distance.metric() == DistanceMetric::DotProduct {
            let near = self.walk_wide(&InSpace(&self.distance), query, entry, &IN_SPACE);
            let met: EntryPoints = near.into_iter().filter(|n| !entries.contains(n)).collect();
            entries.extend(met);
        }
        add_probes::<D>(&mut entries, count, num_probes);
        Some(entries)
    }

    /// The nodes the walk down from `entry` enters the base layer by, the best
    /// first.
    pub(in crate::index::hnsw::native::graph) fn descend(
        &self,
        query: &[f32],
        entry: NodeId,
    ) -> EntryPoints {
        if self.distance.metric() != DistanceMetric::DotProduct {
            return smallvec![self.walk_down(&self.distance, query, entry, 0)];
        }
        self.walk_wide(&self.distance, query, entry, &BY_PRODUCT)
    }

    /// The nodes a walk by `by` ends at in the layer above the base one, the best
    /// first.
    fn walk_wide<E: DistanceEngine>(
        &self,
        by: &E,
        query: &[f32],
        entry: NodeId,
        breadth: &Breadth,
    ) -> EntryPoints {
        let layers = (1..=self.max_layer.load(Ordering::Relaxed)).rev();
        layers.fold(smallvec![entry], |entries: EntryPoints, layer| {
            let walk = LayerWalk {
                layer,
                ef: breadth.width,
                stagnation_limit: 0,
            };
            let found = self.search_layer(by, query, &entries, walk, Some(breadth.entries));
            found.into_iter().map(|(node, _)| node).collect()
        })
    }

    /// The node a greedy walk by `by` goes down to through the layers above
    /// `layer`.
    pub(in crate::index::hnsw::native::graph) fn walk_down<E: DistanceEngine>(
        &self,
        by: &E,
        query: &[f32],
        entry: NodeId,
        layer: usize,
    ) -> NodeId {
        let above = layer + 1..=self.max_layer.load(Ordering::Relaxed);
        above.rev().fold(entry, |at, layer| {
            self.search_layer_single(by, query, at, layer)
        })
    }
}

/// Adds `num_probes` - 1 nodes, [`MAX_PROBES`] at most, drawn among the `count`
/// of the graph from the thread's own generator: no two searches contend for one
/// (#967).
fn add_probes<D: DistanceEngine>(entries: &mut EntryPoints, count: usize, num_probes: usize) {
    if count <= 10 {
        return;
    }
    for _ in 1..num_probes.min(MAX_PROBES + 1) {
        let probe = (NativeHnsw::<D>::next_probe_rng() as usize) % count;
        if !entries.contains(&probe) {
            entries.push(probe);
        }
    }
}

#[cfg(test)]
#[path = "descent_tests.rs"]
pub(in crate::index::hnsw::native) mod tests;
