//! CSR snapshot management for `ConcurrentEdgeStore`.
//!
//! Extracted from `edge_concurrent/mod.rs` to reduce NLOC below the 500 threshold.
//! Contains: `invalidate_snapshot()`, `rebuild_snapshot_best_effort()`,
//! `rebuild_snapshot()`, `build_read_snapshot()`, `has_read_snapshot()`.

use super::super::clustered_index::ClusteredIndex;
use super::super::csr_snapshot::SnapshotBuilder;
use super::super::edge::EdgeStore;
use super::ConcurrentEdgeStore;
use crate::error::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

impl ConcurrentEdgeStore {
    /// Invalidates the clustered read snapshot.
    ///
    /// Called by every write method so that stale data is never served.
    /// Readers fall back to per-shard lookup when the clustered snapshot
    /// is absent.
    #[inline]
    pub(super) fn invalidate_snapshot(&self) {
        // Fast path: skip write lock if snapshot is already absent.
        let guard = self.clustered_snapshot.read();
        if guard.is_some() {
            drop(guard);
            *self.clustered_snapshot.write() = None;
        }
    }

    /// Best-effort CSR snapshot rebuild after a mutation.
    ///
    /// Sets the `csr_dirty` flag and increments the pending-write counter so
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
    /// debounce threshold and marks the snapshot dirty.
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
        self.csr_dirty.store(true, Ordering::Release);
    }

    /// Rebuilds the lock-free `CsrSnapshot` from all shards.
    ///
    /// Acquires read locks on all shards sequentially, merges outgoing edges
    /// into a single `EdgeStore`, builds a `CsrSnapshot` via `SnapshotBuilder`,
    /// and swaps it atomically into `self.csr_snapshot`.
    ///
    /// On failure the previous snapshot is retained (readers see stale but
    /// structurally valid data).
    ///
    /// # Locking contract (must-read)
    ///
    /// The caller **must not** hold a write lock on `edge_ids` **or** any
    /// `shards[*]` lock (read or write) when invoking this method. The
    /// method walks every shard and takes a read lock on each one in turn;
    /// holding a same-shard write lock deadlocks against the reader, and
    /// holding an `edge_ids` write lock deadlocks against the downstream
    /// snapshot consumers in the same lock-order chain.
    ///
    /// The only two supported call sites are:
    ///
    /// * [`build_read_snapshot`](Self::build_read_snapshot) (this file) —
    ///   acquires `edge_ids` as **read-only** and releases per-shard read
    ///   locks between loop iterations.
    /// * The lazy-rebuild path in
    ///   `collection/graph/edge_concurrent/query.rs::ensure_csr_fresh`
    ///   (reachable from `get_csr_snapshot`) — runs with no outer locks
    ///   held.
    ///
    /// Mutation methods (`add_edge`, `remove_edge`, `flush`, …) must
    /// instead call
    /// [`rebuild_snapshot_best_effort`](Self::rebuild_snapshot_best_effort)
    /// which only flips the dirty flag and defers the actual rebuild to
    /// the next reader. Cross-reference: `docs/CONCURRENCY_MODEL.md`
    /// (graph collection lock-ordering section).
    ///
    /// # Errors
    ///
    /// Returns `Error::SnapshotBuildFailed` if the merge or build fails.
    #[allow(clippy::unnecessary_wraps)] // Reason: Result kept for future allocation-failure propagation
    pub(crate) fn rebuild_snapshot(&self) -> Result<()> {
        // Rebuilds install in the order they read the shards.
        let _building = self.csr_build.lock();
        #[cfg(test)]
        super::csr_hooks::rebuild_starts()?;
        // Build a merged EdgeStore from all shards (outgoing edges only).
        // We iterate shards directly instead of using `to_merged_edge_store()`
        // to avoid acquiring `edge_ids` (which may already be write-locked
        // by the calling mutation method).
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
    /// rebuild `rebuilding` that cleared the dirty flag (or found it
    /// clear).
    ///
    /// The flag was cleared before the shards are read: a mutation that
    /// arrives during the read sets it again, and its write stays counted
    /// in `pending_writes` — only the writes counted before the read are
    /// subtracted. A rebuild that fails, or panics, installs nothing, and
    /// `rebuilding` puts the flag back as it goes: the next reader
    /// retries.
    pub(super) fn rebuild_csr_for(&self, rebuilding: &mut Rebuilding<'_>) {
        // Snapshot the write count *before* reading the shards. The
        // rebuild below reflects exactly these writes; any writer that
        // bumps the counter while we walk the shards must stay counted so
        // the next reader still rebuilds (issue #905 follow-up — a blind
        // `store(0)` after the rebuild would silently drop that increment).
        let observed = self.pending_writes.load(Ordering::Acquire);
        if let Err(e) = self.rebuild_snapshot() {
            tracing::warn!("CSR snapshot rebuild failed: {e}");
            return;
        }
        rebuilding.installed();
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
    /// from disk. The snapshot is automatically invalidated on any write.
    pub fn build_read_snapshot(&self) {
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

        *self.clustered_snapshot.write() = Some(snapshot);

        // Also rebuild the lock-free CSR snapshot. The dirty flag is
        // cleared before the shards are read, not after: an edge added
        // while they are read sets it again, and the next reader rebuilds.
        // Cleared afterwards, the flag would call a snapshot current that
        // lacks that edge.
        let mut rebuilding = Rebuilding::enter(&self.csr_rebuilds, &self.csr_dirty);
        rebuilding.clear_stale_flag_for_a_full_rebuild();
        self.rebuild_csr_for(&mut rebuilding);
    }

    /// Returns `true` if a CSR read snapshot is currently available.
    #[must_use]
    pub fn has_read_snapshot(&self) -> bool {
        self.clustered_snapshot.read().is_some()
    }
}

/// The CSR rebuilds that started and that ended: a reader that finds as
/// many of each, and none started after it read the dirty flag, read a
/// flag no rebuild had cleared without installing its snapshot
/// (`ConcurrentEdgeStore::csr_is_authoritative`).
#[derive(Debug, Default)]
pub(super) struct Rebuilds {
    started: AtomicU64,
    ended: AtomicU64,
}

impl Rebuilds {
    pub(super) const fn new() -> Self {
        Self {
            started: AtomicU64::new(0),
            ended: AtomicU64::new(0),
        }
    }

    /// The count of rebuilds started, when every one of them has ended:
    /// the ended ones read first, so a rebuild that ends in between is
    /// not taken for one that never started.
    pub(super) fn none_running(&self) -> Option<u64> {
        let ended = self.ended.load(Ordering::Acquire);
        let started = self.started.load(Ordering::Acquire);
        (started == ended).then_some(started)
    }

    /// Whether no rebuild started since [`Self::none_running`] answered
    /// `started`.
    pub(super) fn none_since(&self, started: u64) -> bool {
        self.started.load(Ordering::Acquire) == started
    }
}

/// A CSR rebuild in progress: counted started before it clears the dirty
/// flag, and ended when it is dropped, so that a reader never takes a
/// clear flag for a current snapshot while the snapshot is being replaced.
///
/// Dropped without having [`installed`](Self::installed) a snapshot — the
/// rebuild failed, or panicked — it sets the flag it cleared again, before
/// it counts itself ended: the snapshot is still stale, and the next
/// reader rebuilds.
pub(super) struct Rebuilding<'a> {
    count: &'a Rebuilds,
    stale: &'a AtomicBool,
    owes_a_csr: bool,
}

impl<'a> Rebuilding<'a> {
    pub(super) fn enter(count: &'a Rebuilds, stale: &'a AtomicBool) -> Self {
        count.started.fetch_add(1, Ordering::AcqRel);
        Self {
            count,
            stale,
            owes_a_csr: false,
        }
    }

    /// Clears the dirty flag; `true` when it was set — the snapshot is
    /// stale and this rebuild owes a new one.
    pub(super) fn clear_stale_flag(&mut self) -> bool {
        self.owes_a_csr = self.stale.swap(false, Ordering::AcqRel);
        self.owes_a_csr
    }

    /// The rebuild installed its snapshot.
    /// Clears the flag for a rebuild its caller asked for whatever the
    /// flag says — after a load, a flush, a bulk write. It owes a snapshot
    /// either way: a store filled without a write that sets the flag has
    /// a snapshot that lacks its edges, and a rebuild that ends without
    /// installing one must not leave that snapshot looking current.
    pub(super) fn clear_stale_flag_for_a_full_rebuild(&mut self) {
        self.stale.store(false, Ordering::Release);
        self.owes_a_csr = true;
    }

    pub(super) fn installed(&mut self) {
        self.owes_a_csr = false;
    }
}

impl Drop for Rebuilding<'_> {
    fn drop(&mut self) {
        if self.owes_a_csr {
            self.stale.store(true, Ordering::Release);
        }
        self.count.ended.fetch_add(1, Ordering::AcqRel);
    }
}
