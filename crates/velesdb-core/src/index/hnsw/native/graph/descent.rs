//! Where a search enters the base layer: the walk down the upper ones, and the
//! random probes added to what it finds.
//!
//! One node is taken down from layer to layer, the nearest to the query. Under
//! `DotProduct` that walk stops at a long row whose links lead to nothing better,
//! in whichever direction it points: each layer is searched
//! [`DESCENT_WIDTH`] wide instead, and the best [`DESCENT_ENTRIES`] rows found
//! are where the next layer is entered.

use super::super::distance::DistanceEngine;
use super::super::layer::NodeId;
use super::{NativeHnsw, NO_ENTRY_POINT};
use crate::distance::DistanceMetric;
use smallvec::{smallvec, SmallVec};
use std::sync::atomic::Ordering;

/// How many nodes the search of an upper layer keeps under `DotProduct`.
const DESCENT_WIDTH: usize = 64;

/// How many of them the next layer is entered by.
const DESCENT_ENTRIES: usize = 8;

/// The most random probes a search adds.
const MAX_PROBES: usize = 3;

/// The nodes a layer is entered by, the best first.
pub(in crate::index::hnsw::native::graph) type EntryPoints =
    SmallVec<[NodeId; DESCENT_ENTRIES + MAX_PROBES]>;

impl<D: DistanceEngine> NativeHnsw<D> {
    /// The nodes the base layer is entered by for `query`, `num_probes` - 1 of
    /// them random, or `None` when the graph holds no node.
    pub(in crate::index::hnsw::native::graph) fn base_entry_points(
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
        add_probes::<D>(&mut entries, count, num_probes);
        Some(entries)
    }

    /// The nodes of the base layer the walk down from `entry` reaches.
    pub(in crate::index::hnsw::native::graph) fn descend(
        &self,
        query: &[f32],
        entry: NodeId,
    ) -> EntryPoints {
        let upper = (1..=self.max_layer.load(Ordering::Relaxed)).rev();
        if self.distance.metric() != DistanceMetric::DotProduct {
            return smallvec![upper.fold(entry, |at, layer| {
                self.search_layer_single(query, at, layer)
            })];
        }
        upper.fold(smallvec![entry], |entries: EntryPoints, layer| {
            let best = Some(DESCENT_ENTRIES);
            let found = self.search_layer(query, &entries, DESCENT_WIDTH, layer, 0, best);
            found.into_iter().map(|(node, _)| node).collect()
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
