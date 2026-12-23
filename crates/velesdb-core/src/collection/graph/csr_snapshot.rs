//! Zero-copy CSR (Compressed Sparse Row) snapshot for cache-friendly BFS traversal.
//!
//! Extracted from `edge.rs` to reduce NLOC. Contains:
//! - `CsrSnapshot`: Immutable CSR snapshot of the graph
//! - `SnapshotBuilder`: Builds a `CsrSnapshot` from an `EdgeStore`
//! - `EdgePredicate` trait + `LabelFilter` / `NoFilter` implementations
//! - `AdjacencySource` trait for generic traversal

use super::clustered_index::ClusteredIndex;
use super::edge::EdgeStore;
use super::label_table::LabelId;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// EdgePredicate trait and filters (Task 7: predicate pushdown)
// ---------------------------------------------------------------------------

/// Trait for predicate pushdown filtering in [`CsrSnapshot`].
///
/// Implementations evaluate whether an edge should be included in traversal
/// results directly at the CSR level, avoiding materialisation of non-matching
/// edges.
pub trait EdgePredicate: Send + Sync {
    /// Returns `true` if the edge `(target, edge_id, label_id)` should be
    /// included in the result set.
    fn matches(&self, target: u64, edge_id: u64, label_id: LabelId) -> bool;
}

/// Filters edges by a set of allowed [`LabelId`]s.
///
/// Only edges whose label is in the `allowed` set pass the predicate.
pub struct LabelFilter {
    allowed: FxHashSet<LabelId>,
}

impl LabelFilter {
    /// Creates a new `LabelFilter` accepting only the given label IDs.
    #[must_use]
    pub fn new(allowed: FxHashSet<LabelId>) -> Self {
        Self { allowed }
    }
}

impl EdgePredicate for LabelFilter {
    #[inline]
    fn matches(&self, _target: u64, _edge_id: u64, label_id: LabelId) -> bool {
        self.allowed.contains(&label_id)
    }
}

/// Accepts all edges (no-op predicate).
///
/// Optimised away by monomorphisation — the compiler inlines the constant
/// `true` return, producing zero overhead compared to an unfiltered path.
pub struct NoFilter;

impl EdgePredicate for NoFilter {
    #[inline]
    fn matches(&self, _target: u64, _edge_id: u64, _label_id: LabelId) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// AdjacencySource trait (Task 9: generic BFS)
// ---------------------------------------------------------------------------

/// Source of adjacency data for traversal algorithms.
///
/// Abstracts neighbor access so that BFS/DFS algorithms can work with
/// either [`CsrSnapshot`] (zero-copy) or [`EdgeStore`] (legacy) without
/// code duplication.
pub trait AdjacencySource {
    /// Returns the target node IDs reachable from `node_id`.
    fn neighbors(&self, node_id: u64) -> Vec<u64>;
}

impl AdjacencySource for CsrSnapshot {
    /// Returns neighbors from the CSR contiguous array (copies to Vec).
    #[inline]
    fn neighbors(&self, node_id: u64) -> Vec<u64> {
        self.neighbors(node_id).to_vec()
    }
}

impl AdjacencySource for EdgeStore {
    /// Returns outgoing neighbor target IDs from the edge index.
    #[inline]
    fn neighbors(&self, node_id: u64) -> Vec<u64> {
        self.get_outgoing(node_id)
            .iter()
            .map(|e| e.target())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// CsrSnapshot
// ---------------------------------------------------------------------------

/// Immutable CSR (Compressed Sparse Row) snapshot of the graph for zero-copy traversals.
///
/// All arrays are contiguous in memory for optimal cache locality during BFS/DFS.
///
/// # Memory layout
///
/// ```text
/// offsets[i]..offsets[i+1] = range of neighbors for node at index i
/// targets[offset]          = target node_id
/// edge_ids[offset]         = edge ID
/// label_ids[offset]        = interned LabelId
/// ```
///
/// `offsets` has length `node_count + 1`, where `offsets[node_count] == targets.len()`.
#[derive(Debug, Clone)]
pub struct CsrSnapshot {
    /// Offset array: `offsets[i]..offsets[i+1]` = neighbor range for node at index `i`.
    /// Length = `node_count + 1`. `offsets[node_count] == targets.len()`.
    ///
    /// `u32` because every value is bounded by `targets.len()`: a snapshot
    /// approaching `u32::MAX` edges would already hold >100 GB of parallel
    /// `u64` arrays. Halving this array doubles the node ranges that fit in
    /// a cache line on the BFS hot path.
    offsets: Vec<u32>,
    /// Contiguous storage of target node IDs for all outgoing edges.
    targets: Vec<u64>,
    /// Contiguous storage of edge IDs, parallel to `targets`.
    edge_ids: Vec<u64>,
    /// Contiguous storage of interned label IDs, parallel to `targets`.
    label_ids: Vec<LabelId>,
    /// Mapping `node_id → index` in the offsets array for O(1) lookup.
    /// Values are bounded by `node_count` (same `u32` argument as `offsets`).
    node_to_index: FxHashMap<u64, u32>,
    /// Mapping `index → node_id` (inverse of `node_to_index`).
    index_to_node: Vec<u64>,
    /// Interned label strings for label-based filtering. Each entry shares
    /// its allocation with the `label_to_idx` key — the snapshot owns one
    /// `Arc<str>` per distinct label, not two `String`s.
    label_table: Vec<Arc<str>>,
    /// Reverse map: label string → label index for O(1) lookup.
    label_to_idx: FxHashMap<Arc<str>, u32>,
    /// How many edge mutations a `ConcurrentEdgeStore` had counted when the
    /// build of this snapshot began (see `edge_concurrent/csr_state.rs`).
    /// Carried here so both are published together. 0 for an `EdgeStore`'s
    /// own snapshot, which no write can outdate: it is dropped by each.
    mutations: u64,
}

impl CsrSnapshot {
    /// The same snapshot, built from edges read once `mutations` edge
    /// mutations had been counted.
    pub(super) fn counted_at(self, mutations: u64) -> Self {
        Self { mutations, ..self }
    }

    /// The mutation count [`Self::counted_at`] set.
    #[inline]
    pub(super) fn mutations(&self) -> u64 {
        self.mutations
    }

    /// The target ids of each node, one entry per distinct target.
    pub(super) fn to_clustered_index(&self) -> ClusteredIndex {
        let mut index = ClusteredIndex::with_capacity(self.node_count(), self.edge_count());
        for &source in &self.index_to_node {
            for &target in self.neighbors(source) {
                index.insert(source, target);
            }
        }
        index
    }

    /// Returns the `(offset, len)` range for a node, or `None` if absent.
    #[inline]
    fn range_of(&self, node_id: u64) -> Option<(usize, usize)> {
        let &idx = self.node_to_index.get(&node_id)?;
        let idx = idx as usize;
        let start = self.offsets[idx] as usize;
        let end = self.offsets[idx + 1] as usize;
        Some((start, end))
    }

    /// Returns neighbor target IDs for a source node as a zero-copy slice.
    #[must_use]
    #[inline]
    pub fn neighbors(&self, node_id: u64) -> &[u64] {
        if let Some((start, end)) = self.range_of(node_id) {
            &self.targets[start..end]
        } else {
            &[]
        }
    }

    /// Returns edge IDs for a source node as a zero-copy slice.
    ///
    /// Parallel to `neighbors()`: `edge_ids[i]` is the edge connecting
    /// `node_id` to `neighbors()[i]`.
    #[must_use]
    #[inline]
    pub fn edge_ids(&self, node_id: u64) -> &[u64] {
        if let Some((start, end)) = self.range_of(node_id) {
            &self.edge_ids[start..end]
        } else {
            &[]
        }
    }

    /// Returns interned label IDs for a source node as a zero-copy slice.
    ///
    /// Parallel to `neighbors()`: `label_ids[i]` is the label of the edge
    /// connecting `node_id` to `neighbors()[i]`.
    #[must_use]
    #[inline]
    pub fn label_ids(&self, node_id: u64) -> &[LabelId] {
        if let Some((start, end)) = self.range_of(node_id) {
            &self.label_ids[start..end]
        } else {
            &[]
        }
    }

    /// Returns the label string for a neighbor at position `neighbor_idx`
    /// relative to the node's offset.
    ///
    /// Returns `None` if `source_id` is absent or `neighbor_idx` is out of range.
    #[must_use]
    #[inline]
    pub fn label_at(&self, source_id: u64, neighbor_idx: usize) -> Option<&str> {
        let (start, end) = self.range_of(source_id)?;
        if neighbor_idx >= end - start {
            return None;
        }
        let label_id = self.label_ids[start + neighbor_idx];
        self.label_table
            .get(label_id.as_u32() as usize)
            .map(AsRef::as_ref)
    }

    /// `(target, edge_id)` of every edge out of `node_id` whose label
    /// `rel_filter` names, or of every edge when it is empty, in stored
    /// order: how every traversal by relationship type reads a node here.
    ///
    /// An edge whose label is not in the snapshot's table is followed only
    /// without a filter.
    pub(crate) fn followed_edges<'a>(
        &'a self,
        node_id: u64,
        rel_filter: &'a FxHashSet<&'a str>,
    ) -> impl Iterator<Item = (u64, u64)> + 'a {
        let edges = self.neighbors(node_id).iter().zip(self.edge_ids(node_id));
        edges
            .enumerate()
            .filter(move |&(i, _)| {
                rel_filter.is_empty()
                    || self
                        .label_at(node_id, i)
                        .is_some_and(|label| rel_filter.contains(label))
            })
            .map(|(_, (&target, &edge_id))| (target, edge_id))
    }

    /// Returns the outgoing degree of a node.
    #[must_use]
    #[inline]
    pub fn degree(&self, node_id: u64) -> usize {
        if let Some((start, end)) = self.range_of(node_id) {
            end - start
        } else {
            0
        }
    }

    /// Returns `true` if the node exists in this snapshot.
    #[must_use]
    #[inline]
    pub fn contains_node(&self, node_id: u64) -> bool {
        self.node_to_index.contains_key(&node_id)
    }

    /// Returns the number of source nodes in this snapshot.
    #[must_use]
    #[inline]
    pub fn node_count(&self) -> usize {
        self.index_to_node.len()
    }

    /// Returns the total number of outgoing edges in this snapshot.
    #[must_use]
    #[inline]
    pub fn edge_count(&self) -> usize {
        self.targets.len()
    }

    /// Returns the number of distinct edge labels in this snapshot.
    #[must_use]
    #[inline]
    pub fn distinct_label_count(&self) -> usize {
        self.label_table.len()
    }

    /// Checks whether a label string exists in the interned table.
    ///
    /// Used for fast pre-filtering: if a rel-type filter contains labels
    /// not present in the snapshot, those branches can be skipped entirely.
    #[must_use]
    #[inline]
    pub fn has_label(&self, label: &str) -> bool {
        self.label_to_idx.contains_key(label)
    }

    /// Returns an iterator over neighbors that match the given predicate.
    ///
    /// Only edges for which `predicate.matches(target, edge_id, label_id)`
    /// returns `true` are yielded. Non-matching edges are skipped without
    /// materialisation.
    ///
    /// Each yielded item is `(target_id, edge_id, label_id)`.
    pub fn neighbors_filtered<'a, P: EdgePredicate>(
        &'a self,
        node_id: u64,
        predicate: &'a P,
    ) -> impl Iterator<Item = (u64, u64, LabelId)> + 'a {
        let (start, end) = self.range_of(node_id).unwrap_or((0, 0));
        (start..end).filter_map(move |i| {
            let target = self.targets[i];
            let edge_id = self.edge_ids[i];
            let lid = self.label_ids[i];
            if predicate.matches(target, edge_id, lid) {
                Some((target, edge_id, lid))
            } else {
                None
            }
        })
    }

    /// Returns a reference to the internal offsets array (for testing/validation).
    #[cfg(test)]
    pub(crate) fn offsets(&self) -> &[u32] {
        &self.offsets
    }
}

// ---------------------------------------------------------------------------
// SnapshotBuilder
// ---------------------------------------------------------------------------

/// Builds a [`CsrSnapshot`] from an [`EdgeStore`].
///
/// This is a stateless namespace — no persistent state is held.
/// Construction complexity is O(N + E) where N = nodes, E = edges.
pub(crate) struct SnapshotBuilder;

impl SnapshotBuilder {
    /// Builds a `CsrSnapshot` from the given `EdgeStore`.
    ///
    /// Labels are interned locally: the snapshot's `LabelId`s index its own
    /// `label_table` vec, independent of the store's table (#2089 removed
    /// the always-discarded `&LabelTable` parameter this once took).
    ///
    /// # Algorithm
    ///
    /// 1. Collect all unique source `node_id`s from `edge_store.outgoing`.
    /// 2. Sort for deterministic layout.
    /// 3. Build `node_to_index` / `index_to_node`.
    /// 4. For each node in order, iterate outgoing edges and fill
    ///    `targets`, `edge_ids`, `label_ids`.
    /// 5. Accumulate `offsets`.
    pub fn build(edge_store: &EdgeStore) -> CsrSnapshot {
        // 1. Collect unique source node_ids
        let mut node_ids: Vec<u64> = edge_store.outgoing_keys();

        // 2. Sort for deterministic layout
        node_ids.sort_unstable();

        let node_count = node_ids.len();
        let total_edges: usize = edge_store.total_outgoing_edges();

        // 3. Build node_to_index and index_to_node
        let mut node_to_index =
            FxHashMap::with_capacity_and_hasher(node_count, rustc_hash::FxBuildHasher);
        for (idx, &nid) in node_ids.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            // Reason: node_count is bounded by the edge count; a u32-overflowing
            // snapshot would already hold >100 GB of parallel u64 arrays.
            node_to_index.insert(nid, idx as u32);
        }

        // 4 & 5. Fill arrays
        let mut offsets: Vec<u32> = Vec::with_capacity(node_count + 1);
        let mut targets = Vec::with_capacity(total_edges);
        let mut edge_ids_buf = Vec::with_capacity(total_edges);
        let mut label_ids_buf: Vec<LabelId> = Vec::with_capacity(total_edges);
        let mut label_table_vec: Vec<Arc<str>> = Vec::new();
        let mut label_to_idx: FxHashMap<Arc<str>, u32> =
            FxHashMap::with_capacity_and_hasher(16, rustc_hash::FxBuildHasher);
        debug_assert!(
            u32::try_from(total_edges).is_ok(),
            "CSR snapshot edge count {total_edges} exceeds the u32 offset domain"
        );

        for &nid in &node_ids {
            #[allow(clippy::cast_possible_truncation)]
            // Reason: bounded by total_edges, debug-asserted above.
            offsets.push(targets.len() as u32);
            edge_store.for_each_outgoing_edge(nid, |edge| {
                targets.push(edge.target());
                edge_ids_buf.push(edge.id());
                // Always use local interning for label_ids stored in CSR.
                // label_at() resolves against the local label_table vec.
                let local_idx = intern_local(&mut label_to_idx, &mut label_table_vec, edge.label());
                label_ids_buf.push(LabelId::from_u32(local_idx));
            });
        }
        // Final offset sentinel
        #[allow(clippy::cast_possible_truncation)]
        // Reason: bounded by total_edges, debug-asserted above.
        offsets.push(targets.len() as u32);

        CsrSnapshot {
            offsets,
            targets,
            edge_ids: edge_ids_buf,
            label_ids: label_ids_buf,
            node_to_index,
            index_to_node: node_ids,
            label_table: label_table_vec,
            label_to_idx,
            mutations: 0,
        }
    }

    /// Creates an empty `CsrSnapshot` (no nodes, no edges).
    #[must_use]
    pub fn empty() -> CsrSnapshot {
        CsrSnapshot {
            offsets: vec![0],
            targets: Vec::new(),
            edge_ids: Vec::new(),
            label_ids: Vec::new(),
            node_to_index: FxHashMap::default(),
            index_to_node: Vec::new(),
            label_table: Vec::new(),
            label_to_idx: FxHashMap::default(),
            mutations: 0,
        }
    }
}

/// Interns `label_str` into the snapshot-local label table, returning its
/// index.
///
/// Looks up by `&str` BEFORE inserting: `entry()` demands an owned key,
/// which would allocate one String per EDGE just to probe a map whose
/// distinct-key count is the label vocabulary (typically tens). The owned
/// `Arc<str>` is built only on the first sighting of a label, and that one
/// allocation is shared between the vec entry and the map key.
fn intern_local(
    label_to_idx: &mut FxHashMap<Arc<str>, u32>,
    label_table: &mut Vec<Arc<str>>,
    label_str: &str,
) -> u32 {
    if let Some(&idx) = label_to_idx.get(label_str) {
        return idx;
    }
    let idx = label_table.len();
    #[allow(clippy::cast_possible_truncation)]
    // Reason: label count bounded by schema size
    let idx = idx as u32;
    let shared: Arc<str> = Arc::from(label_str);
    label_table.push(Arc::clone(&shared));
    label_to_idx.insert(shared, idx);
    idx
}
