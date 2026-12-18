//! Read-only query and traversal methods for `ConcurrentEdgeStore`.
//!
//! Extracted from the main module for single-responsibility:
//! - Edge lookups (by node, by label, by ID)
//! - BFS traversal
//! - Edge count

use super::super::csr_snapshot::{CsrSnapshot, EdgePredicate};
use super::super::traversal::{TraversalConfig, TraversalResult};
use super::super::traversal_csr::{bfs_traverse_csr, bfs_traverse_csr_filtered};
use super::snapshot::Rebuilding;
use super::{ConcurrentEdgeStore, GraphEdge};
use arc_swap::Guard;
use rustc_hash::FxHashSet;
use std::collections::VecDeque;
use std::sync::Arc;

impl ConcurrentEdgeStore {
    /// Gets all outgoing edges from a node (thread-safe).
    #[must_use]
    pub fn get_outgoing(&self, node_id: u64) -> Vec<GraphEdge> {
        let shard = &self.shards[self.shard_index(node_id)];
        let guard = shard.read();
        guard.get_outgoing(node_id).into_iter().cloned().collect()
    }

    /// Gets all incoming edges to a node (thread-safe).
    #[must_use]
    pub fn get_incoming(&self, node_id: u64) -> Vec<GraphEdge> {
        let shard = &self.shards[self.shard_index(node_id)];
        let guard = shard.read();
        guard.get_incoming(node_id).into_iter().cloned().collect()
    }

    /// Gets at most `cap` outgoing edges from a node, plus the node's TOTAL
    /// outgoing degree (thread-safe).
    ///
    /// Work and allocation are O(cap), never O(degree) — the bound reaches
    /// the shard's index scan itself (#1820). Both values are read under ONE
    /// shard guard, so the pair cannot tear: the degree always describes the
    /// same instant as the edges, which is what lets a caller derive an
    /// honest `truncated = total > cap` signal.
    #[must_use]
    pub fn get_outgoing_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        let shard = &self.shards[self.shard_index(node_id)];
        let guard = shard.read();
        let total = guard.outgoing_degree(node_id);
        let edges = guard
            .get_outgoing_bounded(node_id, cap)
            .into_iter()
            .cloned()
            .collect();
        drop(guard);
        (edges, total)
    }

    /// Gets at most `cap` incoming edges to a node, plus the node's TOTAL
    /// incoming degree (thread-safe) — the mirror of
    /// [`Self::get_outgoing_bounded`], same O(cap) and same single-guard
    /// consistency.
    #[must_use]
    pub fn get_incoming_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        let shard = &self.shards[self.shard_index(node_id)];
        let guard = shard.read();
        let total = guard.incoming_degree(node_id);
        let edges = guard
            .get_incoming_bounded(node_id, cap)
            .into_iter()
            .cloned()
            .collect();
        drop(guard);
        (edges, total)
    }

    /// Gets neighbors (target nodes) of a given node.
    ///
    /// When a CSR read snapshot is available (see
    /// [`build_read_snapshot()`](Self::build_read_snapshot)), this returns
    /// a copy from contiguous memory without resolving individual edges.
    /// Falls back to per-shard edge lookup otherwise.
    #[must_use]
    pub fn get_neighbors(&self, node_id: u64) -> Vec<u64> {
        let snapshot = self.clustered_snapshot.read();
        if let Some(idx) = snapshot.as_ref() {
            return idx.get_neighbors(node_id).to_vec();
        }
        drop(snapshot);
        self.get_outgoing(node_id)
            .iter()
            .map(GraphEdge::target)
            .collect()
    }

    /// Invokes `f` with a borrowed slice of outgoing neighbor IDs.
    ///
    /// When the CSR snapshot is available, `f` receives a zero-copy `&[u64]`
    /// from contiguous memory. Otherwise, a temporary `Vec<u64>` is built
    /// from per-shard edge lookup.
    ///
    /// Prefer this over [`get_neighbors`](Self::get_neighbors) in tight
    /// loops (BFS frontiers) where the caller processes IDs inline.
    #[inline]
    pub fn with_neighbors<F, R>(&self, node_id: u64, f: F) -> R
    where
        F: FnOnce(&[u64]) -> R,
    {
        let snapshot = self.clustered_snapshot.read();
        if let Some(idx) = snapshot.as_ref() {
            return f(idx.get_neighbors(node_id));
        }
        drop(snapshot);
        let fallback: Vec<u64> = self
            .get_outgoing(node_id)
            .iter()
            .map(GraphEdge::target)
            .collect();
        f(&fallback)
    }

    /// Gets outgoing edges filtered by label (thread-safe).
    ///
    /// # Performance Note
    ///
    /// This method delegates to the underlying `EdgeStore::get_outgoing_by_label`
    /// which uses the composite index `(source_id, label) -> edge_ids` for O(1) lookup
    /// when available (EPIC-019 US-003). Falls back to filtering if index not populated.
    #[must_use]
    pub fn get_outgoing_by_label(&self, node_id: u64, label: &str) -> Vec<GraphEdge> {
        let shard_idx = self.shard_index(node_id);
        let shard = self.shards[shard_idx].read();
        shard
            .get_outgoing_by_label(node_id, label)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Gets incoming edges filtered by label (thread-safe).
    #[must_use]
    pub fn get_incoming_by_label(&self, node_id: u64, label: &str) -> Vec<GraphEdge> {
        // Composite (target, label) index — the pre-fix shape cloned every
        // incoming edge of the node and filtered afterwards, O(in-degree)
        // with a String + properties clone per edge on super-nodes.
        let shard = &self.shards[self.shard_index(node_id)];
        let guard = shard.read();
        guard
            .get_incoming_by_label(node_id, label)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Gets all edges with a specific label across all shards.
    ///
    /// # Performance Warning
    ///
    /// This method iterates through ALL shards and aggregates results.
    /// For large graphs with many shards, this can be expensive.
    /// Consider using `get_outgoing_by_label(node_id, label)` if you know
    /// the source node, which is O(k) instead of O(shards × edges_per_label).
    #[must_use]
    pub fn get_edges_by_label(&self, label: &str) -> Vec<GraphEdge> {
        self.shards
            .iter()
            .flat_map(|shard| {
                shard
                    .read()
                    .get_edges_by_label(label)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Checks if an edge with the given ID exists.
    #[must_use]
    /// Returns the highest edge id in the store, if any.
    ///
    /// O(edges) over the id registry — no edge cloning.
    pub fn max_edge_id(&self) -> Option<u64> {
        self.edge_ids.read().keys().max().copied()
    }

    /// Returns `true` when an edge with `edge_id` exists.
    pub fn contains_edge(&self, edge_id: u64) -> bool {
        self.edge_ids.read().contains_key(&edge_id)
    }

    /// Gets an edge by ID using optimized source shard lookup.
    ///
    /// Returns `None` if the edge doesn't exist.
    #[must_use]
    pub fn get_edge(&self, edge_id: u64) -> Option<GraphEdge> {
        // Get source_id from registry for direct shard lookup
        let source_id = *self.edge_ids.read().get(&edge_id)?;
        let shard_idx = self.shard_index(source_id);
        self.shards[shard_idx].read().get_edge(edge_id).cloned()
    }

    /// Traverses the graph using BFS from a starting node.
    ///
    /// Returns all nodes reachable within `max_depth` hops.
    ///
    /// When a CSR read snapshot is available, neighbor lookups are zero-copy
    /// slices from contiguous memory. Otherwise uses Read-Copy-Drop pattern
    /// with per-shard locks.
    #[must_use]
    pub fn traverse_bfs(&self, start: u64, max_depth: u32) -> Vec<u64> {
        let mut visited = FxHashSet::default();
        let mut queue = VecDeque::new();
        queue.push_back((start, 0u32));

        while let Some((node, depth)) = queue.pop_front() {
            if depth > max_depth || !visited.insert(node) {
                continue;
            }

            self.with_neighbors(node, |neighbors| {
                for &neighbor in neighbors {
                    if !visited.contains(&neighbor) {
                        queue.push_back((neighbor, depth + 1));
                    }
                }
            });
        }

        visited.into_iter().collect()
    }

    /// Returns the total edge count.
    ///
    /// Reads the `edge_ids` registry length — every edge is registered there
    /// exactly once regardless of how many shards it spans, so this is O(1)
    /// where the per-shard `outgoing` walk was O(distinct source nodes).
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.edge_ids.read().len()
    }

    /// Returns `len()` — alias for `edge_count()` for API parity with `EdgeStore`.
    #[must_use]
    pub fn len(&self) -> usize {
        self.edge_count()
    }

    /// Returns `true` if the store contains no edges.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.edge_ids.read().is_empty()
    }

    /// Returns the number of distinct edge labels in the graph.
    ///
    /// Planner-grade read: honors the issue-#905 write debounce instead of
    /// forcing a full CSR rebuild on every call — the pre-fix behavior made
    /// a single edge insert charge the NEXT `MATCH` query an O(E) clone of
    /// the whole edge set just to refresh this count. The value may lag live
    /// writes by up to `CSR_REBUILD_WRITE_THRESHOLD` mutations, which is
    /// well inside what a selectivity heuristic tolerates.
    ///
    /// The one forced rebuild left is the bootstrap: a store that has edges
    /// but has never built a snapshot (label table still empty) rebuilds
    /// once so small graphs — and every fresh collection — report exact
    /// counts immediately.
    ///
    /// While another thread's rebuild is in progress the count is that of
    /// the snapshot being replaced.
    #[must_use]
    pub fn label_count(&self) -> usize {
        let bootstrap_needed = {
            let snapshot = self.csr_snapshot.load();
            snapshot.distinct_label_count() == 0 && !self.edge_ids.read().is_empty()
        };
        if bootstrap_needed || self.csr_rebuild_due() {
            self.ensure_csr_fresh();
        }
        let snapshot = self.csr_snapshot.load();
        snapshot.distinct_label_count()
    }

    /// Returns all edges across all shards (cloned).
    ///
    /// Uses the `edge_ids` registry to look up each edge exactly once in its
    /// source shard, avoiding double-counting for cross-shard edges.
    ///
    /// # Performance Warning
    ///
    /// Iterates all edges and clones each one. For large graphs, prefer
    /// targeted queries (`get_outgoing`, `get_edges_by_label`).
    #[must_use]
    pub fn all_edges(&self) -> Vec<GraphEdge> {
        let ids = self.edge_ids.read();
        let mut result = Vec::with_capacity(ids.len());
        for (&edge_id, &source_id) in ids.iter() {
            let shard_idx = self.shard_index(source_id);
            let guard = self.shards[shard_idx].read();
            if let Some(edge) = guard.get_edge(edge_id) {
                result.push(edge.clone());
            }
        }
        drop(ids);
        result
    }

    /// Returns the out-degree of a node without materializing edge vectors.
    ///
    /// Uses CSR snapshot when available for O(1) lookup without shard locking.
    #[must_use]
    #[inline]
    pub fn outgoing_degree(&self, node_id: u64) -> usize {
        let snapshot = self.clustered_snapshot.read();
        if let Some(idx) = snapshot.as_ref() {
            return idx.neighbor_count(node_id);
        }
        drop(snapshot);
        let shard_idx = self.shard_index(node_id);
        self.shards[shard_idx].read().outgoing_degree(node_id)
    }

    /// Returns the in-degree of a node without materializing edge vectors.
    #[must_use]
    #[inline]
    pub fn incoming_degree(&self, node_id: u64) -> usize {
        let shard_idx = self.shard_index(node_id);
        self.shards[shard_idx].read().incoming_degree(node_id)
    }

    /// Rebuilds the CSR snapshot if the dirty flag is set.
    ///
    /// One thread clears the flag and rebuilds. A caller that finds the
    /// flag clear returns at once — also while that rebuild is still
    /// running, when the snapshot is the one being replaced. This method
    /// does not wait for a rebuild in progress: a caller that must not read
    /// a stale snapshot asks [`Self::authoritative_csr`], and reads the
    /// shards when it answers `None`.
    ///
    /// The write-count debounce (issue #905) is applied one level up, in
    /// `authoritative_csr`, which rebuilds only once enough writes have
    /// accumulated.
    #[inline]
    pub(super) fn ensure_csr_fresh(&self) {
        if !self.csr_dirty.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let mut rebuilding = Rebuilding::enter(&self.csr_rebuilds, &self.csr_dirty);
        if rebuilding.clear_stale_flag() {
            self.rebuild_csr_for(&mut rebuilding);
        }
    }

    /// Returns `true` when the CSR snapshot reflects every committed write,
    /// i.e. it is safe to traverse without first rebuilding: no write is
    /// pending **and** no rebuild is replacing the snapshot.
    ///
    /// A rebuild clears the dirty flag before it reads the shards, so the
    /// flag alone is clear for as long as the rebuild runs while the
    /// snapshot is still the old one; and one that fails sets it again
    /// only as it ends. So the rebuilds are read around the flag: as many
    /// ended as started, then the flag clear, then none started since. A
    /// rebuild counts itself started before it clears the flag and ended
    /// after it set it again: a clear flag read here belongs to a snapshot
    /// that is installed, or to a rebuild that started after the first
    /// read, which the last one sees (`loom_tests`,
    /// `loom_csr_authoritative_snapshot_holds_every_completed_write`).
    ///
    /// When the snapshot is not authoritative this returns `false`
    /// **without** triggering a rebuild, so callers with an authoritative
    /// per-shard fallback (issue #905 debounce) can avoid the O(N+E)
    /// rebuild on every read after a write.
    #[inline]
    #[must_use]
    pub(crate) fn csr_is_authoritative(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.csr_rebuilds.none_running().is_some_and(|started| {
            !self.csr_dirty.load(Ordering::Acquire) && self.csr_rebuilds.none_since(started)
        })
    }

    /// The CSR snapshot, if it reflects every committed write; `None` when
    /// the caller must read the shards instead.
    ///
    /// Pays for a rebuild first when enough writes have accumulated
    /// ([`Self::csr_rebuild_due`]). While another thread's rebuild runs,
    /// and while the snapshot is stale below the debounce threshold, the
    /// answer is `None`: the snapshot at hand is not current.
    #[must_use]
    pub(crate) fn authoritative_csr(&self) -> Option<Guard<Arc<CsrSnapshot>>> {
        if self.csr_rebuild_due() {
            self.ensure_csr_fresh();
        }
        self.csr_is_authoritative()
            .then(|| self.csr_snapshot.load())
    }

    /// Returns `true` when enough writes have accumulated that the next CSR
    /// read should pay for a rebuild rather than continue serving from the
    /// per-shard fallback (issue #905 debounce threshold reached).
    #[inline]
    #[must_use]
    pub(crate) fn csr_rebuild_due(&self) -> bool {
        self.pending_writes
            .load(std::sync::atomic::Ordering::Acquire)
            >= super::CSR_REBUILD_WRITE_THRESHOLD
    }

    /// Returns the current CSR snapshot (lock-free read).
    ///
    /// The returned `Guard` dereferences to `Arc<CsrSnapshot>` and keeps
    /// the snapshot alive for the duration of the borrow. No locks are
    /// acquired — this is a single atomic load.
    ///
    /// If the snapshot is dirty (mutation occurred since last rebuild),
    /// triggers a lazy rebuild before returning.
    ///
    /// While another thread's rebuild is in progress this returns the
    /// snapshot that rebuild is replacing, without waiting for it: it can
    /// lack the latest writes. A caller that needs every committed write
    /// uses [`Self::authoritative_csr`] and falls back to the shards.
    #[must_use]
    pub fn get_csr_snapshot(&self) -> Guard<Arc<CsrSnapshot>> {
        self.ensure_csr_fresh();
        self.csr_snapshot.load()
    }

    /// BFS traversal on the CSR snapshot (lock-free, zero-copy).
    ///
    /// Loads the current snapshot atomically and delegates to
    /// [`bfs_traverse_csr`] for the actual traversal.
    /// Triggers a lazy CSR rebuild if dirty.
    ///
    /// While another thread's rebuild is in progress this returns the
    /// snapshot that rebuild is replacing, without waiting for it: it can
    /// lack the latest writes. A caller that needs every committed write
    /// uses [`Self::authoritative_csr`] and falls back to the shards.
    #[must_use]
    pub fn traverse_bfs_csr(&self, source: u64, config: &TraversalConfig) -> Vec<TraversalResult> {
        self.ensure_csr_fresh();
        let snapshot = self.csr_snapshot.load();
        bfs_traverse_csr(&snapshot, source, config)
    }

    /// BFS traversal with predicate pushdown on the CSR snapshot.
    ///
    /// Loads the current snapshot atomically and delegates to
    /// [`bfs_traverse_csr_filtered`] which applies the predicate at the
    /// CSR level, avoiding materialisation of non-matching edges.
    /// Triggers a lazy CSR rebuild if dirty.
    ///
    /// While another thread's rebuild is in progress this returns the
    /// snapshot that rebuild is replacing, without waiting for it: it can
    /// lack the latest writes. A caller that needs every committed write
    /// uses [`Self::authoritative_csr`] and falls back to the shards.
    #[must_use]
    pub fn traverse_bfs_filtered<P: EdgePredicate>(
        &self,
        source: u64,
        config: &TraversalConfig,
        predicate: &P,
    ) -> Vec<TraversalResult> {
        self.ensure_csr_fresh();
        let snapshot = self.csr_snapshot.load();
        bfs_traverse_csr_filtered(&snapshot, source, config, predicate)
    }
}
