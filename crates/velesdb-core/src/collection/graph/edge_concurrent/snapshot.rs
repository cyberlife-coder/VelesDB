//! Read snapshot management for `ConcurrentEdgeStore`: the CSR snapshot and
//! the clustered neighbour snapshot, both under the one validity protocol
//! of [`SnapshotValidity`](super::validity::SnapshotValidity).
//!
//! Contains: `invalidate_snapshot()`, `rebuild_snapshot_best_effort()`,
//! `rebuild_snapshot()`, `build_read_snapshot()`, `has_read_snapshot()`.

use super::super::clustered_index::ClusteredIndex;
use super::super::csr_snapshot::SnapshotBuilder;
use super::super::edge::EdgeStore;
use super::validity::Rebuilding;
use super::ConcurrentEdgeStore;
use crate::error::Result;
use parking_lot::{MappedRwLockReadGuard, RwLockReadGuard};
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl ConcurrentEdgeStore {
    /// Marks the clustered read snapshot stale and drops it.
    ///
    /// Called by every write method once the shards hold the write, so
    /// that stale data is never served: readers fall back to per-shard
    /// lookup until a full rebuild installs a current snapshot.
    #[inline]
    pub(super) fn invalidate_snapshot(&self) {
        self.clustered.mark_stale();
        // Fast path: skip write lock if snapshot is already absent.
        let guard = self.clustered_snapshot.read();
        if guard.is_some() {
            drop(guard);
            *self.clustered_snapshot.write() = None;
        }
    }

    /// The clustered snapshot, when it holds every write that completed
    /// ([`SnapshotValidity::is_current`](super::validity::SnapshotValidity::is_current));
    /// `None` when the caller must read the shards. A full rebuild that a
    /// write raced installs a snapshot that lacks the write: the write set
    /// the flag again, and the snapshot is not current.
    pub(super) fn current_clustered(&self) -> Option<MappedRwLockReadGuard<'_, ClusteredIndex>> {
        if !self.clustered.is_current() {
            return None;
        }
        RwLockReadGuard::try_map(self.clustered_snapshot.read(), Option::as_ref).ok()
    }

    /// Best-effort CSR snapshot rebuild after a mutation.
    ///
    /// Marks the snapshot stale and increments the pending-write counter so
    /// the lazy rebuild can be debounced (issue #905). The actual O(N+E)
    /// rebuild is deferred until either a reader observes
    /// [`CSR_REBUILD_WRITE_THRESHOLD`](super::CSR_REBUILD_WRITE_THRESHOLD)
    /// accumulated writes, or a reader that has no per-shard fallback forces
    /// it. Until then readers fall back to the authoritative per-shard data.
    #[inline]
    pub(super) fn rebuild_snapshot_best_effort(&self) {
        self.record_pending_writes(1);
    }

    /// Records `count` accumulated edge mutations toward the CSR rebuild
    /// debounce threshold and marks the snapshot stale.
    ///
    /// Batch writers (`add_edges_batch`) must report the actual number of
    /// edges inserted (issue #905 follow-up): reporting a flat `1` per batch
    /// would let a bulk-loaded graph stay permanently below
    /// [`CSR_REBUILD_WRITE_THRESHOLD`](super::CSR_REBUILD_WRITE_THRESHOLD),
    /// so the CSR fast path would never engage.
    #[inline]
    pub(super) fn record_pending_writes(&self, count: u64) {
        if count == 0 {
            return;
        }
        self.pending_writes.fetch_add(count, Ordering::AcqRel);
        self.csr.mark_stale();
    }

    /// Reads every shard and installs the lock-free `CsrSnapshot` built
    /// from them in `self.csr_snapshot`. Run only as the read and install
    /// of a rebuild, under its build lock ([`Self::rebuild_csr_for`]).
    ///
    /// On failure the previous snapshot is retained (readers see stale but
    /// structurally valid data).
    ///
    /// # Locking contract (must-read)
    ///
    /// The caller **must not** hold a write lock on `edge_ids` **or** any
    /// `shards[*]` lock (read or write). The method walks every shard and
    /// takes a read lock on each one in turn; holding a same-shard write
    /// lock deadlocks against the reader. It does not take `edge_ids`.
    ///
    /// Mutation methods (`add_edge`, `remove_edge`, `flush`, …) must
    /// instead call
    /// [`rebuild_snapshot_best_effort`](Self::rebuild_snapshot_best_effort)
    /// which only marks the snapshot stale and defers the actual rebuild to
    /// the next reader. Cross-reference: `docs/CONCURRENCY_MODEL.md`
    /// (graph collection lock-ordering section).
    ///
    /// # Errors
    ///
    /// Returns `Error::SnapshotBuildFailed` if the merge or build fails.
    #[allow(clippy::unnecessary_wraps)] // Reason: Result kept for future allocation-failure propagation
    fn rebuild_snapshot(&self) -> Result<()> {
        #[cfg(test)]
        super::csr_hooks::rebuild_starts()?;
        // Build a merged EdgeStore from all shards (outgoing edges only).
        // We iterate shards directly instead of using `to_merged_edge_store()`
        // to avoid acquiring `edge_ids`.
        let mut merged = EdgeStore::new();
        for shard in &self.shards {
            let guard = shard.read();
            for edge in guard.all_edges() {
                // Ignore duplicates — cross-shard edges appear in both shards
                // but `add_edge` deduplicates by edge ID.
                let _ = merged.add_edge(edge.clone());
            }
        }
        let new_snapshot = SnapshotBuilder::build(&merged);
        #[cfg(test)]
        super::csr_hooks::reached(super::csr_hooks::At::ShardsRead);
        self.csr_snapshot.store(Arc::new(new_snapshot));
        Ok(())
    }

    /// Rebuilds the CSR snapshot from the shards as they are now, for the
    /// rebuild `rebuilding` that cleared the stale flag.
    ///
    /// A mutation that arrives during the read marks the snapshot stale
    /// again, and its write stays counted in `pending_writes` — only the
    /// writes counted before the read are subtracted. A rebuild that fails,
    /// or panics, installs nothing, and `rebuilding` marks the snapshot
    /// stale again as it ends: the next reader retries.
    pub(super) fn rebuild_csr_for(&self, rebuilding: &mut Rebuilding<'_>) {
        // Snapshot the write count *before* reading the shards. The
        // rebuild below reflects exactly these writes; any writer that
        // bumps the counter while we walk the shards must stay counted so
        // the next reader still rebuilds (issue #905 follow-up — a blind
        // `store(0)` after the rebuild would silently drop that increment).
        let observed = self.pending_writes.load(Ordering::Acquire);
        if let Err(e) = rebuilding.build(|| self.rebuild_snapshot()) {
            tracing::warn!("CSR snapshot rebuild failed: {e}");
            return;
        }
        // Subtract only the writes accounted for, saturating at zero so two
        // rebuilds cannot underflow the counter — a plain `fetch_sub` could
        // wrap to ~`u64::MAX` and wedge `csr_rebuild_due` permanently true
        // (forcing a rebuild on every read).
        let _ = self
            .pending_writes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                Some(cur.saturating_sub(observed))
            });
    }

    /// Builds a CSR-like read snapshot from current shard state.
    ///
    /// The snapshot stores only outgoing neighbor **target node IDs** per source
    /// node in contiguous memory, enabling [`with_neighbors()`](Self::with_neighbors)
    /// to provide zero-copy `&[u64]` access without shard locking.
    ///
    /// # Limitation — target IDs only
    ///
    /// The snapshot does **not** store edge IDs, labels, or properties.
    /// It is optimized for BFS neighbor expansion where only connectivity
    /// matters. To retrieve full edge metadata (edge ID, label, properties),
    /// use [`get_outgoing()`](Self::get_outgoing) which reads from the
    /// authoritative shard data.
    ///
    /// Call this after bulk inserts, after `flush()`, or after loading
    /// from disk. The snapshot is automatically invalidated on any write;
    /// one that a write raced is installed, and is not current: readers
    /// read the shards until the next full rebuild.
    pub fn build_read_snapshot(&self) {
        // Both snapshots: the stale flag is cleared before the shards are
        // read, not after — an edge added while they are read sets it
        // again, and the snapshot is not taken for current. Cleared
        // afterwards, the flag would call a snapshot current that lacks
        // that edge.
        let mut rebuilding = self.clustered.begin();
        rebuilding.clear_stale_flag_for_a_full_rebuild();
        let Ok(()) = rebuilding.build(|| {
            self.install_clustered();
            Ok::<(), std::convert::Infallible>(())
        });
        drop(rebuilding);

        let mut rebuilding = self.csr.begin();
        rebuilding.clear_stale_flag_for_a_full_rebuild();
        self.rebuild_csr_for(&mut rebuilding);
    }

    /// Reads every edge and installs the clustered snapshot built from
    /// them: the read and install of a full rebuild, under its build lock.
    fn install_clustered(&self) {
        let ids = self.edge_ids.read();
        let edge_count = ids.len();
        // Rough estimate: each edge contributes one outgoing target entry.
        let mut snapshot = ClusteredIndex::with_capacity(edge_count, edge_count);
        for (&edge_id, &source_id) in ids.iter() {
            let shard_idx = self.shard_index(source_id);
            let guard = self.shards[shard_idx].read();
            if let Some(edge) = guard.get_edge(edge_id) {
                snapshot.insert(source_id, edge.target());
            }
        }
        // Every edge is in the snapshot; the id map is not read again.
        drop(ids);
        // Compact once to eliminate any fragmentation from insert order.
        snapshot.compact();
        #[cfg(test)]
        super::csr_hooks::reached(super::csr_hooks::At::ClusteredRead);
        *self.clustered_snapshot.write() = Some(snapshot);
    }

    /// Returns `true` if a clustered read snapshot is installed and holds
    /// every write that completed.
    #[must_use]
    pub fn has_read_snapshot(&self) -> bool {
        self.current_clustered().is_some()
    }
}
