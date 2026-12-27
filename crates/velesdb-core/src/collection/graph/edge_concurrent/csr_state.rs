//! The read snapshots of a `ConcurrentEdgeStore`, and the one rule that says
//! whether a read may use them.
//!
//! # Freshness: one count of edge mutations
//!
//! The shards are authoritative: a writer changes them first, then raises
//! [`CsrState::record_mutations`] before it returns. A build reads that count
//! **before** it reads the first shard, and the snapshot carries the count it
//! read, so both are published in one store. A snapshot is current when its
//! count is the store's ([`CsrState::is_current`], the only place that
//! decides it), and a rebuild is due once the two differ by
//! [`CSR_REBUILD_WRITE_THRESHOLD`] (issue #905 debounce).
//!
//! Why a current snapshot misses no acknowledged write: a write is counted
//! after its shard change, so a build that read the count of that write reads
//! the shards after the change. A write the build did not count makes the
//! store's count higher than the snapshot's, whether the build happened to
//! see the change or not. Nothing is cleared or subtracted when a build
//! publishes, so a write landing during it cannot be forgotten.
//!
//! # One builder at a time
//!
//! Builds hold [`CsrState::build`], and read the count under it, so a
//! snapshot is only ever replaced by one of the same count or a higher one.
//! A traversal has the shards to fall back on and never waits for that lock:
//! while another thread builds, it reads the shards. A caller without a
//! fallback waits, then asks again whether the snapshot is current, since the
//! build it waited for may have started before the caller's last write.
//!
//! Lock order: `build`, then one shard read lock at a time. A writer never
//! takes `build`, so the order has no cycle (`docs/CONCURRENCY_MODEL.md`).

use super::super::clustered_index::ClusteredIndex;
use super::super::csr_snapshot::{CsrSnapshot, SnapshotBuilder};
use super::super::edge::EdgeStore;
use super::CSR_REBUILD_WRITE_THRESHOLD;
use arc_swap::{ArcSwap, ArcSwapOption, Guard};
use parking_lot::{Mutex, MutexGuard, RwLock};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Deduplicated neighbor ids per source node, with the mutation count of the
/// CSR snapshot they were copied from.
pub(super) struct ClusteredSnapshot {
    pub(super) index: ClusteredIndex,
    mutations: u64,
}

/// Snapshots, mutation count and build lock of one edge store.
pub(super) struct CsrState {
    /// Every outgoing edge, as the last build read them. Possibly older than
    /// the shards: read it only through this type.
    snapshot: ArcSwap<CsrSnapshot>,
    /// Built on request only (`build_read_snapshot`), dropped by the next
    /// write to free its memory.
    clustered: ArcSwapOption<ClusteredSnapshot>,
    /// Edge mutations applied to the shards since the store was created.
    mutations: AtomicU64,
    /// Serializes builds.
    build: Mutex<()>,
}

impl CsrState {
    /// The state of a store without edges, which its snapshot is current for.
    pub(super) fn new() -> Self {
        Self {
            snapshot: ArcSwap::from_pointee(SnapshotBuilder::empty()),
            clustered: ArcSwapOption::empty(),
            mutations: AtomicU64::new(0),
            build: Mutex::new(()),
        }
    }

    /// Counts `count` edge mutations. The writer calls it once its shard
    /// change is done and its locks are released, and before it returns.
    ///
    /// A batch reports every edge it inserted (issue #905 follow-up): one per
    /// batch would leave a bulk-loaded graph below the rebuild threshold.
    #[inline]
    pub(super) fn record_mutations(&self, count: u64) {
        self.mutations.fetch_add(count, Ordering::AcqRel);
        if self.clustered.load().is_some() {
            self.clustered.store(None);
        }
    }

    /// Whether what was built at `built_at` mutations holds every write
    /// acknowledged so far: the one rule a read of a snapshot goes by.
    #[inline]
    fn is_current(&self, built_at: u64) -> bool {
        built_at == self.mutations.load(Ordering::Acquire)
    }

    /// Whether the published CSR snapshot is current.
    #[inline]
    pub(super) fn snapshot_is_current(&self) -> bool {
        self.is_current(self.snapshot.load().mutations())
    }

    /// Whether enough writes have accumulated since the last build for a
    /// traversal to pay for the next one.
    #[inline]
    pub(super) fn due(&self) -> bool {
        let built_at = self.snapshot.load().mutations();
        let mutations = self.mutations.load(Ordering::Acquire);
        mutations.saturating_sub(built_at) >= CSR_REBUILD_WRITE_THRESHOLD
    }

    /// The published CSR snapshot, current or not: for a planner's estimate.
    pub(super) fn latest(&self) -> Guard<Arc<CsrSnapshot>> {
        self.snapshot.load()
    }

    /// The CSR snapshot when it is current, `None` when a traversal should
    /// read the shards. Rebuilds first when that is due, and never waits.
    pub(super) fn for_traversal(
        &self,
        shards: &[RwLock<EdgeStore>],
    ) -> Option<Guard<Arc<CsrSnapshot>>> {
        self.refresh(shards);
        let snapshot = self.snapshot.load();
        self.is_current(snapshot.mutations()).then_some(snapshot)
    }

    /// Rebuilds the CSR snapshot when that is due and no other thread is
    /// building; otherwise a few atomic loads.
    pub(super) fn refresh(&self, shards: &[RwLock<EdgeStore>]) {
        if !self.due() {
            return;
        }
        if let Some(building) = self.build.try_lock() {
            // Another build may have published since the first look.
            if self.due() {
                self.attempt(&building, shards, |_| {});
            }
        }
    }

    /// A CSR snapshot holding every write acknowledged before the call: the
    /// published one when it is current, else one built now, after any build
    /// already under way.
    pub(super) fn current(&self, shards: &[RwLock<EdgeStore>]) -> Guard<Arc<CsrSnapshot>> {
        if !self.snapshot_is_current() {
            drop(self.hold_current(shards, |_| {}));
        }
        self.snapshot.load()
    }

    /// Waits for the build lock, builds unless the build it waited for left a
    /// current snapshot, and keeps the lock for the caller.
    pub(super) fn hold_current(
        &self,
        shards: &[RwLock<EdgeStore>],
        observe: impl FnMut(usize),
    ) -> MutexGuard<'_, ()> {
        let building = self.build.lock();
        if !self.snapshot_is_current() {
            self.attempt(&building, shards, observe);
        }
        building
    }

    /// Makes both snapshots current as of the call.
    pub(super) fn build_both(&self, shards: &[RwLock<EdgeStore>], observe: impl FnMut(usize)) {
        let building = self.hold_current(shards, observe);
        let snapshot = self.snapshot.load();
        self.clustered.store(Some(Arc::new(ClusteredSnapshot {
            index: snapshot.to_clustered_index(),
            mutations: snapshot.mutations(),
        })));
        drop(building);
    }

    /// One build. `_building` is the guard of [`Self::build`], held
    /// throughout; `observe` sees each shard once it has been read and
    /// released, a test seam.
    fn attempt(
        &self,
        _building: &MutexGuard<'_, ()>,
        shards: &[RwLock<EdgeStore>],
        observe: impl FnMut(usize),
    ) {
        // Before the first shard: a write counted from here on may be missing
        // from the edges read below, and is then not in this count either.
        let mutations = self.mutations.load(Ordering::Acquire);
        let merged = merge_outgoing(shards, observe);
        let snapshot = SnapshotBuilder::build(&merged).counted_at(mutations);
        self.snapshot.store(Arc::new(snapshot));
    }

    /// The clustered index when there is one and it is current.
    #[inline]
    pub(super) fn clustered(&self) -> Option<Arc<ClusteredSnapshot>> {
        let clustered = self.clustered.load_full();
        clustered.filter(|clustered| self.is_current(clustered.mutations))
    }
}

/// Every shard's outgoing edges in one store, each node's in the order its
/// shard lists them, so a traversal answers alike from the snapshot and from
/// the shards. The shards are read one after the other, never together.
fn merge_outgoing(shards: &[RwLock<EdgeStore>], mut observe: impl FnMut(usize)) -> EdgeStore {
    let mut merged = EdgeStore::new();
    for (index, shard) in shards.iter().enumerate() {
        let guard = shard.read();
        for source in guard.outgoing_keys() {
            guard.for_each_outgoing_edge(source, |edge| {
                // An ID moved to another shard between two shard reads is
                // kept once; that write is not in this build's count.
                let _ = merged.add_edge_outgoing_only(edge.clone());
            });
        }
        drop(guard);
        observe(index);
    }
    merged
}

#[cfg(test)]
#[path = "csr_state_tests.rs"]
mod tests;
