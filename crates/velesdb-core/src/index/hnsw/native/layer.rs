//! HNSW Layer implementation.
//!
//! A single layer in the HNSW hierarchy containing node adjacency lists.

use parking_lot::RwLock;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::Arc;

use super::csr_adjacency::{CsrAdjacency, CsrState, NeighborSlice};

/// Unique identifier for a node in the graph.
pub type NodeId = usize;

/// No anchor: the entry point, a node not anchored yet, or one a loaded graph
/// could not reach.
const NO_ANCHOR: u32 = u32::MAX;

/// The links chosen for a node.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Links {
    pub(crate) nodes: Vec<NodeId>,
    /// How many of `nodes`, from the first, were chosen together: none stands
    /// for another, and a later choice among them need not compare them again.
    pub(crate) agreed: usize,
}

/// A single layer in the HNSW hierarchy.
#[derive(Debug)]
pub struct Layer {
    /// Adjacency list: node_id -> list of neighbor node_ids
    pub(crate) neighbors: Vec<RwLock<Vec<NodeId>>>,
    /// The [`Links::agreed`] of each list, written under the list's lock. Not
    /// saved: 0, as for a list written whole, only has the next choice compare
    /// every pair.
    agreed: Vec<AtomicU16>,
    /// Base layer only: each node's anchor, the node whose list holds the one
    /// edge to it that eviction never removes (#2259). Four bytes a slot, the
    /// width node ids already have on disk. Empty in upper layers.
    anchors: Vec<AtomicU32>,
    /// Whether this is the base layer, the one that records anchors.
    base: bool,
    /// Flat CSR adjacency published for lock-free hot-path reads (#2075),
    /// with the per-node stamps that decide which nodes it may serve.
    /// Empty on upper layers — only the base layer maintains it; the
    /// `Vec<RwLock>` write side stays authoritative everywhere.
    csr: CsrState,
}

impl Layer {
    /// Creates a new upper layer with the given capacity.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            neighbors: (0..capacity).map(|_| RwLock::new(Vec::new())).collect(),
            agreed: (0..capacity).map(|_| AtomicU16::new(0)).collect(),
            anchors: Vec::new(),
            base: false,
            csr: CsrState::with_nodes(0),
        }
    }

    /// Creates the base layer (layer 0), which also records every node's
    /// anchor.
    pub(crate) fn new_base(capacity: usize) -> Self {
        Self {
            neighbors: (0..capacity).map(|_| RwLock::new(Vec::new())).collect(),
            agreed: (0..capacity).map(|_| AtomicU16::new(0)).collect(),
            anchors: (0..capacity).map(|_| AtomicU32::new(NO_ANCHOR)).collect(),
            base: true,
            csr: CsrState::with_nodes(capacity),
        }
    }

    /// Ensures the layer has capacity for the given node_id.
    pub(crate) fn ensure_capacity(&mut self, node_id: NodeId) {
        while self.neighbors.len() <= node_id {
            self.neighbors.push(RwLock::new(Vec::new()));
            self.agreed.push(AtomicU16::new(0));
        }
        if self.base {
            while self.anchors.len() <= node_id {
                self.anchors.push(AtomicU32::new(NO_ANCHOR));
            }
            self.csr.ensure_nodes(self.neighbors.len());
        }
    }

    /// The layer at `level` of the hierarchy: level 0, the base layer, records
    /// anchors, whichever path creates it.
    pub(crate) fn at_level(level: usize, capacity: usize) -> Self {
        if level == 0 {
            Self::new_base(capacity)
        } else {
            Self::new(capacity)
        }
    }

    /// Whether this layer records anchors: the base layer only.
    pub(in crate::index::hnsw::native) fn records_anchors(&self) -> bool {
        self.base
    }

    /// The node whose list holds `node`'s protected edge, if `node` has one.
    #[inline]
    pub(in crate::index::hnsw::native) fn anchor_of(&self, node: NodeId) -> Option<NodeId> {
        self.anchors
            .get(node)
            .map(|anchor| anchor.load(Ordering::Acquire))
            .filter(|&anchor| anchor != NO_ANCHOR)
            .and_then(|anchor| NodeId::try_from(anchor).ok())
    }

    /// Records `parent` as `node`'s anchor.
    ///
    /// The caller holds `parent`'s list lock and has just made sure `node` is
    /// in that list: an evictor must take the same lock, so it can never see
    /// the anchor without the edge, nor remove the edge after the anchor.
    ///
    /// Node ids are persisted as `u32`, so every one fits; an id that did not
    /// would only leave `node` unprotected.
    #[inline]
    pub(in crate::index::hnsw::native) fn set_anchor(&self, node: NodeId, parent: NodeId) {
        if let (Some(anchor), Ok(parent)) = (self.anchors.get(node), u32::try_from(parent)) {
            anchor.store(parent, Ordering::Release);
        }
    }

    /// Drops `node`'s anchor. The entry point is the tree's root and has none;
    /// clearing only unprotects an edge, so no list lock is needed.
    #[inline]
    pub(in crate::index::hnsw::native) fn clear_anchor(&self, node: NodeId) {
        if let Some(anchor) = self.anchors.get(node) {
            anchor.store(NO_ANCHOR, Ordering::Release);
        }
    }

    /// Gets the neighbors of a node (a copy, for the GPU CSR export and tests).
    #[cfg(any(test, feature = "gpu"))]
    #[inline]
    pub(crate) fn get_neighbors(&self, node_id: NodeId) -> Vec<NodeId> {
        if node_id < self.neighbors.len() {
            self.neighbors[node_id].read().clone()
        } else {
            Vec::new()
        }
    }

    /// Runs a closure with immutable access to a node's adjacency list under a read lock.
    #[inline]
    pub(crate) fn with_neighbors<R>(
        &self,
        node_id: NodeId,
        f: impl FnOnce(&[NodeId]) -> R,
    ) -> Option<R> {
        if node_id < self.neighbors.len() {
            let guard = self.neighbors[node_id].read();
            Some(f(&guard))
        } else {
            None
        }
    }

    /// Sets the neighbors for a node, a list nothing is known of.
    #[inline]
    pub(crate) fn set_neighbors(&self, node_id: NodeId, neighbors: Vec<NodeId>) {
        let links = Links {
            nodes: neighbors,
            agreed: 0,
        };
        self.set_links(node_id, links);
    }

    /// Sets the links chosen for a node.
    #[inline]
    pub(crate) fn set_links(&self, node_id: NodeId, links: Links) {
        self.update_links(node_id, |list, agreed| {
            let changed = *list != links.nodes;
            *list = links.nodes;
            *agreed = links.agreed;
            ((), changed)
        });
    }

    /// Stamps a write to `node_id`'s list, now `list`, under its write
    /// lock. Freshness and liveness follow content, not calls: a write that
    /// left the list as it was — a presized slot a load touched without
    /// linking, an edge already present, an eviction that kept the list —
    /// is not a write any snapshot could miss, so it neither stamps nor
    /// dirties the node; only a non-empty list makes it live.
    #[inline]
    fn stamp_write(&self, node_id: NodeId, changed: bool, list: &[NodeId]) {
        if changed {
            self.csr.mark_written(node_id, !list.is_empty());
        }
    }

    /// The published CSR snapshot (base layer only; `None` on upper layers
    /// and before the first build). Never rebuilds — a writer's traversal
    /// calls this too. It may predate some nodes' writes, which is why it
    /// is only ever read through [`Self::with_neighbors_resolved`].
    #[inline]
    pub(crate) fn csr_snapshot(&self) -> Option<Arc<CsrAdjacency>> {
        self.csr.snapshot()
    }

    /// Reader-side CSR rebuild (base layer only), taken at query entry: a
    /// rebuild runs once the nodes written since the last one reach the
    /// amortization threshold, otherwise this costs a few loads. Writers
    /// never call it, so a write never pays the O(live + E) rebuild.
    pub(crate) fn refresh_csr(&self) {
        if self.base {
            self.csr.refresh(&self.neighbors);
        }
    }

    /// Forced CSR rebuild (base layer only): `remap_ids` and graph load —
    /// the points that already pay O(N + E) themselves.
    pub(crate) fn rebuild_csr(&self) {
        if !self.base {
            return;
        }
        // Non-blocking, as every build is: a forced rebuild that *waited*
        // on a contended neighbor lock could deadlock the caller (which may
        // hold `Layers`). Contention keeps the published snapshot, whose
        // stamps still send every node written since to the lock path.
        self.csr.rebuild(&self.neighbors);
    }

    /// Reads a node's adjacency through the CSR `snapshot` when the node's
    /// stamp says no write reached it since that snapshot's build, else
    /// through the per-node lock — one entry point so the search helpers
    /// keep a single `NeighborSlice` body. `snapshot` is hoisted by the
    /// caller once per traversal; pass `None` for upper layers.
    #[inline]
    pub(crate) fn with_neighbors_resolved<R>(
        &self,
        node_id: NodeId,
        snapshot: Option<&CsrAdjacency>,
        f: impl FnOnce(NeighborSlice<'_>) -> R,
    ) -> Option<R> {
        if let Some(slice) = snapshot.and_then(|csr| self.csr.serve(csr, node_id)) {
            return Some(f(NeighborSlice::Csr(slice)));
        }
        self.with_neighbors(node_id, |ns| f(NeighborSlice::Live(ns)))
    }

    /// Mutates the neighbors for a node in-place under a single write lock.
    /// `f` returns its result and whether it changed the list, which is then a
    /// list nothing is known of ([`Links::agreed`]).
    #[inline]
    pub(crate) fn with_neighbors_mut<R>(
        &self,
        node_id: NodeId,
        f: impl FnOnce(&mut Vec<NodeId>) -> (R, bool),
    ) -> Option<R> {
        self.update_links(node_id, |list, agreed| {
            let (result, changed) = f(list);
            if changed {
                *agreed = 0;
            }
            (result, changed)
        })
    }

    /// Mutates a node's list, and how many of its first entries were chosen
    /// together ([`Links::agreed`]), under a single write lock. `f` returns its
    /// result and whether it changed the list: only a change is stamped, so a
    /// write that kept the list keeps its node served from the snapshot. Debug
    /// builds check the report.
    #[inline]
    pub(crate) fn update_links<R>(
        &self,
        node_id: NodeId,
        f: impl FnOnce(&mut Vec<NodeId>, &mut usize) -> (R, bool),
    ) -> Option<R> {
        let (lock, known) = (self.neighbors.get(node_id)?, self.agreed.get(node_id)?);
        let mut guard = lock.write();
        #[cfg(debug_assertions)]
        let before = guard.clone();
        let mut agreed = usize::from(known.load(Ordering::Relaxed));
        let (result, changed) = f(&mut guard, &mut agreed);
        #[cfg(debug_assertions)]
        debug_assert!(changed || *guard == before, "an unreported change");
        known.store(u16::try_from(agreed).unwrap_or(0), Ordering::Relaxed);
        self.stamp_write(node_id, changed, &guard);
        drop(guard);
        Some(result)
    }

    /// Remaps all neighbor IDs using the provided old-to-new mapping.
    ///
    /// After graph reordering, node IDs change. This method updates every
    /// neighbor reference in the layer to use the new IDs, and reorders the
    /// adjacency lists themselves so that slot `new_id` contains the neighbors
    /// of the node that was formerly at `old_id`.
    pub(crate) fn remap_ids(&mut self, old_to_new: &[usize]) {
        self.rename_neighbor_ids(old_to_new);
        self.permute_lists(old_to_new);
        self.forget_agreed();
        self.remap_anchors(old_to_new);
        // Every list was rewritten without a stamp: the old snapshot's
        // numbering goes whether or not the rebuild succeeds, and the
        // epochs restart under this exclusive access, so a graph whose
        // epochs ran out builds again.
        self.restart_csr();
    }

    /// Has the next choice in each list compare every pair.
    pub(crate) fn forget_agreed(&mut self) {
        for agreed in &mut self.agreed {
            *agreed.get_mut() = 0;
        }
    }

    /// Restarts the CSR state (base layer only) over the nodes the lists
    /// hold, once they were written wholesale — `remap_ids`, graph load —
    /// then forces the rebuild: `live` is derived from the lists' content,
    /// not from the writes that put it there.
    pub(crate) fn restart_csr(&mut self) {
        if self.base {
            let live = self.populated_nodes();
            self.csr.reset(live);
        }
        self.rebuild_csr();
    }

    /// One past the highest slot holding a non-empty list.
    fn populated_nodes(&mut self) -> usize {
        self.neighbors
            .iter_mut()
            .rposition(|list| !list.get_mut().is_empty())
            .map_or(0, |last| last + 1)
    }

    /// Phase 1 of [`Self::remap_ids`]: renames every neighbor id within each
    /// adjacency list.
    fn rename_neighbor_ids(&mut self, old_to_new: &[usize]) {
        let count = old_to_new.len();
        for lock in &self.neighbors {
            let mut neighbors = lock.write();
            for id in neighbors.iter_mut() {
                if *id < count {
                    *id = old_to_new[*id];
                }
            }
        }
    }

    /// Phase 2 of [`Self::remap_ids`]: reorders the adjacency lists
    /// themselves. Extracts all lists (releases write locks), then applies
    /// the old→new permutation in-place via cycle decomposition so that slot
    /// `new_id` ends up with the list that was at `old_id` — without
    /// allocating a second full-size `Vec<Vec<NodeId>>`.
    fn permute_lists(&mut self, old_to_new: &[usize]) {
        let count = old_to_new.len();
        let mut extracted: Vec<Vec<NodeId>> = self
            .neighbors
            .iter()
            .map(|lock| std::mem::take(&mut *lock.write()))
            .collect();

        // Build inverse mapping: new_to_old[new_id] = old_id, so the
        // cycle-decomposition below can be driven forward ("output slot i
        // receives element from slot new_to_old[i]").
        let n = count.min(extracted.len());
        let mut new_to_old: Vec<usize> = (0..n).collect();
        for (old, &new) in old_to_new.iter().enumerate() {
            if old < extracted.len() && new < n {
                new_to_old[new] = old;
            }
        }

        // Apply permutation to the first `n` slots in-place.
        for i in 0..n {
            let mut j = i;
            while new_to_old[j] != i {
                let k = new_to_old[j];
                extracted.swap(j, k);
                new_to_old[j] = j;
                j = k;
            }
            new_to_old[j] = j;
        }

        // Write back all slots (slots >= n were already cleared by mem::take).
        for (i, lock) in self.neighbors.iter().enumerate() {
            *lock.write() = std::mem::take(&mut extracted[i]);
        }
    }

    /// Moves every anchor to its node's new id and renames the parent it
    /// points at, exactly as `remap_ids` does for the adjacency lists.
    fn remap_anchors(&mut self, old_to_new: &[usize]) {
        let rename = |id: NodeId| old_to_new.get(id).copied().unwrap_or(id);
        let old: Vec<u32> = self
            .anchors
            .iter_mut()
            .map(|anchor| std::mem::replace(anchor.get_mut(), NO_ANCHOR))
            .collect();
        for (node, parent) in old.into_iter().enumerate() {
            if parent == NO_ANCHOR {
                continue;
            }
            let Ok(parent) = NodeId::try_from(parent) else {
                continue;
            };
            if let (Some(slot), Ok(renamed)) = (
                self.anchors.get_mut(rename(node)),
                u32::try_from(rename(parent)),
            ) {
                *slot.get_mut() = renamed;
            }
        }
    }
}

#[cfg(test)]
impl Layer {
    /// Rebuild accounting of this layer's CSR.
    pub(crate) fn csr_stats(&self) -> super::csr_adjacency::CsrStats {
        self.csr.stats()
    }

    /// This layer's CSR state as a test reads it: populated nodes served
    /// now, `live`, stamp chunks, edges and accounting.
    pub(crate) fn csr_probe(&self) -> super::csr_adjacency::CsrProbe {
        self.csr.probe(&self.neighbors)
    }

    /// Opens the last CSR epoch, so no build can open another.
    pub(crate) fn exhaust_csr_epochs(&self) {
        self.csr.exhaust_epochs();
    }

    /// Drops the snapshot, so every read takes the lock path.
    pub(crate) fn drop_csr_snapshot(&mut self) {
        self.csr.invalidate();
    }
}
