//! Flat CSR adjacency snapshot for the HNSW base layer (#2075).
//!
//! The write side is unchanged: `Layer::neighbors` stays
//! `Vec<RwLock<Vec<NodeId>>>` and every mutation lands there first. On top of
//! it the base layer publishes an `ArcSwapOption<CsrAdjacency>` — one
//! `offsets: Vec<u32>` (len n+1) plus one contiguous `neighbors: Vec<u32>` —
//! so a hot-path reader walks a plain `&[u32]` instead of paying a per-node
//! read lock plus a scattered heap `Vec` per visit. `u32` is the snapshot's
//! on-disk width already; a node id that does not fit (`> u32::MAX`, the
//! `has_overflow_ids` case) refuses the publish rather than truncating, and
//! the lock path keeps serving.
//!
//! # Freshness: per-node epoch stamps, one owner
//!
//! A snapshot is never stale *as a whole* or fresh as a whole: each node is
//! judged on its own, by [`CsrState::serve`], the only place that decides
//! whether a read may use the snapshot. Every build first opens a new epoch
//! and records it in the snapshot; every write to a node's list stamps that
//! node with the current epoch *while holding the list's write lock*. A node
//! is served from the snapshot only when its stamp is older than the
//! snapshot's epoch; any other node — written since, or appended after the
//! build — is read through its lock, which stays authoritative.
//!
//! Why a write that the build missed always carries a new-enough stamp: the
//! build opens its epoch before it reads any list, and reads each list under
//! that list's read lock. A write the build did not see acquired the write
//! lock after the build released its read lock, so it observes the new epoch
//! and stamps the node with it. A write the build did see may carry the old
//! stamp, and its content is in the snapshot. No dirty flag is cleared at
//! publish time, so a write landing between a build's read and its publish
//! cannot be forgotten — the race a global "clean" flag had.
//!
//! # Rebuild cost: never per write, amortized
//!
//! A write never rebuilds: an insert's own traversal consumes whatever
//! snapshot exists and reads its dirtied nodes through their locks, as every
//! read did before #2075 — so a run of inserts costs what it did then. A
//! reader ([`CsrState::refresh`], called at query entry) rebuilds once the
//! nodes dirtied since the last build reach a fixed fraction of the nodes the
//! snapshot covers ([`CSR_REBUILD_DIRTY_DIVISOR`], floored by
//! [`CSR_REBUILD_MIN_DIRTY`]). Each O(N + E) rebuild is therefore preceded by
//! Ω(N) distinct node writes, and total rebuild work stays linear in the
//! writes — the geometric-threshold rebuilding of Bentley–Saxe and Overmars
//! (see `docs/decisions/hnsw-csr-amortized-rebuild.md`). The end of
//! `insert_batch_parallel` applies the same threshold, so a bulk load
//! publishes its snapshot there and a small batch into a large graph pays
//! nothing; a forced rebuild runs only where the caller
//! already pays O(N + E) itself: `remap_ids`, graph load.
//!
//! Anchors stay out of the snapshot on purpose (#2259): `Vec<AtomicU32>` is
//! a separate mutation channel, already 4 B per node.

use arc_swap::ArcSwapOption;
use parking_lot::{Mutex, RwLock};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use super::layer::NodeId;

/// Fewest nodes dirtied since the last build that justify a reader-side
/// rebuild, so a small graph is not rebuilt for every few writes.
pub(crate) const CSR_REBUILD_MIN_DIRTY: u64 = 64;

/// A reader rebuilds once the nodes dirtied since the last build reach
/// `covered / CSR_REBUILD_DIRTY_DIVISOR`, `covered` being the nodes the
/// current snapshot holds: at most that fraction of a read-mostly graph is
/// read through its locks, and each rebuild is paid for by that many writes.
pub(crate) const CSR_REBUILD_DIRTY_DIVISOR: u64 = 8;

/// The epoch open before the first build. Stamps start at 0, below it, so a
/// node never written is clean against every snapshot.
const FIRST_EPOCH: u32 = 1;

/// Contiguous adjacency snapshot: `neighbors(offsets[i]..offsets[i+1])` is
/// node `i`'s list, as it stood when the build of `epoch` read it. All ids
/// are stored `u32`; conversion back to `NodeId` happens at the read site,
/// where `as usize` is free.
#[derive(Debug)]
pub(crate) struct CsrAdjacency {
    offsets: Vec<u32>,
    neighbors: Vec<u32>,
    epoch: u32,
}

impl CsrAdjacency {
    /// Flattens `lists` into one CSR snapshot of `epoch`, or `None` when any
    /// stored id exceeds `u32::MAX` — the overflow case stays on the lock
    /// path instead of publishing a truncated graph.
    ///
    /// Every per-node lock is taken with `try_read`, never `read`: a build
    /// that *waits* on a neighbor list while the caller holds the `Layers`
    /// read guard closes the same lock cycle #2293 documented (writer
    /// carrying neighbor writes, blocked on `Layers`; reader holding
    /// `Layers`, blocked on the neighbor). Any contention returns `None` and
    /// readers keep the snapshot they have, node stamps deciding the rest.
    pub(crate) fn build(lists: &[RwLock<Vec<NodeId>>], epoch: u32) -> Option<Self> {
        let mut offsets = Vec::with_capacity(lists.len() + 1);
        let mut neighbors = Vec::new();
        offsets.push(0u32);
        for lock in lists {
            {
                let list = lock.try_read()?;
                neighbors.reserve(list.len());
                for &id in list.iter() {
                    neighbors.push(u32::try_from(id).ok()?);
                }
            }
            let end = u32::try_from(neighbors.len()).ok()?;
            offsets.push(end);
        }
        Some(Self {
            offsets,
            neighbors,
            epoch,
        })
    }

    /// Node `id`'s neighbor slice as built, `None` when `id` exceeds the
    /// snapshot's coverage (a node appended after the build). Freshness is
    /// not checked here: readers go through [`CsrState::serve`].
    #[inline]
    fn neighbors(&self, node: usize) -> Option<&[u32]> {
        let &start = self.offsets.get(node)?;
        let &end = self.offsets.get(node + 1)?;
        Some(&self.neighbors[start as usize..end as usize])
    }

    /// Number of nodes the snapshot covers.
    fn nodes(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// Slots the build copied: offsets plus neighbor ids.
    #[cfg(test)]
    fn slots(&self) -> u64 {
        (self.offsets.len() + self.neighbors.len()) as u64
    }
}

/// A neighbor list resolved either from the CSR snapshot or from the live
/// per-node `Vec` — one reader-facing shape over both storage widths so the
/// search helpers keep a single body.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NeighborSlice<'a> {
    /// `u32` ids from the flat snapshot.
    Csr(&'a [u32]),
    /// `NodeId` (`usize`) ids from the locked per-node list.
    Live(&'a [NodeId]),
}

/// Iterator over a [`NeighborSlice`] — one variant match per `next()`,
/// which a per-traversal hot loop predicts perfectly. A `chain`-shaped
/// implementation measured measurably slower than this dispatch.
pub(crate) enum NeighborIter<'a> {
    /// `u32` ids from the flat snapshot, widened to `NodeId` on the fly.
    Csr(std::slice::Iter<'a, u32>),
    /// `NodeId` ids from the locked per-node list.
    Live(std::slice::Iter<'a, NodeId>),
}

impl Iterator for NeighborIter<'_> {
    type Item = NodeId;

    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        match self {
            Self::Csr(iter) => iter.next().map(|&n| n as usize),
            Self::Live(iter) => iter.next().copied(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Csr(iter) => iter.size_hint(),
            Self::Live(iter) => iter.size_hint(),
        }
    }
}

impl ExactSizeIterator for NeighborIter<'_> {}

impl NeighborSlice<'_> {
    /// Iterates every neighbor as `NodeId`.
    #[inline]
    pub(crate) fn iter(&self) -> NeighborIter<'_> {
        match self {
            Self::Csr(s) => NeighborIter::Csr(s.iter()),
            Self::Live(s) => NeighborIter::Live(s.iter()),
        }
    }

    /// Number of neighbors in the list.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Csr(s) => s.len(),
            Self::Live(s) => s.len(),
        }
    }

    /// Neighbor at `index`, converted to `NodeId`.
    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<NodeId> {
        match self {
            Self::Csr(s) => s.get(index).map(|&n| n as usize),
            Self::Live(s) => s.get(index).copied(),
        }
    }
}

/// Rebuild accounting, for the tests that pin the amortized bound.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CsrStats {
    /// Snapshots published.
    pub(crate) builds: u64,
    /// Slots copied by all of them (offsets plus neighbor ids).
    pub(crate) work: u64,
    /// Writes stamped on a node.
    pub(crate) writes: u64,
}

/// The counters behind [`CsrStats`]: atomics, so a write under its list
/// lock never takes a second lock to count itself.
#[cfg(test)]
#[derive(Debug, Default)]
struct StatCounters {
    builds: AtomicU64,
    work: AtomicU64,
    writes: AtomicU64,
}

/// Snapshot, epoch and per-node stamps of one layer. Upper layers hold no
/// stamps and never build, so every call on them is a no-op.
#[derive(Debug)]
pub(crate) struct CsrState {
    snapshot: ArcSwapOption<CsrAdjacency>,
    /// The epoch writes stamp now; a build opens the next one.
    epoch: AtomicU32,
    /// The epoch of each node's last write, stored under its list lock.
    stamps: Vec<AtomicU32>,
    /// Nodes first written since the last build opened its epoch — a
    /// rebuild heuristic only; no read relies on it.
    dirty_nodes: AtomicU64,
    /// Serializes rebuilds so one reader does the O(N+E) work for all.
    build_lock: Mutex<()>,
    #[cfg(test)]
    stats: StatCounters,
}

impl CsrState {
    /// A state stamping `nodes` nodes: the base layer's capacity, or 0 on an
    /// upper layer, which keeps no snapshot.
    pub(crate) fn with_nodes(nodes: usize) -> Self {
        Self {
            snapshot: ArcSwapOption::empty(),
            epoch: AtomicU32::new(FIRST_EPOCH),
            stamps: (0..nodes).map(|_| AtomicU32::new(0)).collect(),
            dirty_nodes: AtomicU64::new(0),
            build_lock: Mutex::new(()),
            #[cfg(test)]
            stats: StatCounters::default(),
        }
    }

    /// Grows the stamps to cover `nodes` nodes; a new node is never written.
    pub(crate) fn ensure_nodes(&mut self, nodes: usize) {
        while self.stamps.len() < nodes {
            self.stamps.push(AtomicU32::new(0));
        }
    }

    /// Stamps `node` as written in the current epoch. The caller holds
    /// `node`'s list write lock: that is what orders the stamp against a
    /// concurrent build (see the module doc).
    #[inline]
    pub(crate) fn mark_written(&self, node: NodeId) {
        let Some(stamp) = self.stamps.get(node) else {
            return;
        };
        let epoch = self.epoch.load(Ordering::Acquire);
        if stamp.swap(epoch, Ordering::AcqRel) < epoch {
            self.dirty_nodes.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(test)]
        self.stats.writes.fetch_add(1, Ordering::Relaxed);
    }

    /// The published snapshot, if any. It may be older than some nodes:
    /// read it only through [`Self::serve`].
    #[inline]
    pub(crate) fn snapshot(&self) -> Option<Arc<CsrAdjacency>> {
        self.snapshot.load_full()
    }

    /// `node`'s list from `snapshot` when no write reached it since that
    /// snapshot's build read it; `None` sends the reader to the lock path.
    /// The single owner of "may a read use the snapshot".
    #[inline]
    pub(crate) fn serve<'a>(&self, snapshot: &'a CsrAdjacency, node: NodeId) -> Option<&'a [u32]> {
        let stamp = self.stamps.get(node)?.load(Ordering::Acquire);
        if stamp < snapshot.epoch {
            snapshot.neighbors(node)
        } else {
            None
        }
    }

    /// Reader-side rebuild, when the nodes dirtied since the last build
    /// reach the amortization threshold; otherwise a snapshot load and a
    /// counter load.
    pub(crate) fn refresh(&self, lists: &[RwLock<Vec<NodeId>>]) {
        let covered = self
            .snapshot
            .load()
            .as_deref()
            .map_or(0, CsrAdjacency::nodes);
        let due = (covered as u64 / CSR_REBUILD_DIRTY_DIVISOR).max(CSR_REBUILD_MIN_DIRTY);
        if self.dirty_nodes.load(Ordering::Relaxed) >= due {
            self.rebuild(lists);
        }
    }

    /// Builds and publishes a snapshot of `lists` now. Returns `false`, and
    /// leaves the published snapshot in place, when another build holds the
    /// build lock, a list is contended, an id overflows `u32`, or the epoch
    /// is exhausted — every node keeps being judged by its stamp.
    pub(crate) fn rebuild(&self, lists: &[RwLock<Vec<NodeId>>]) -> bool {
        let Some(_build) = self.build_lock.try_lock() else {
            return false;
        };
        let Some(epoch) = self.open_epoch() else {
            return false;
        };
        let dirty = self.dirty_nodes.swap(0, Ordering::AcqRel);
        if let Some(snapshot) = CsrAdjacency::build(lists, epoch) {
            self.publish(snapshot);
            true
        } else {
            self.dirty_nodes.fetch_add(dirty, Ordering::Relaxed);
            false
        }
    }

    /// Opens the next epoch for a build about to read the lists, or `None`
    /// once `u32` epochs are exhausted: no build is published after that,
    /// and the last snapshot keeps serving only the nodes its stamps allow.
    fn open_epoch(&self) -> Option<u32> {
        self.epoch
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |e| e.checked_add(1))
            .ok()
            .map(|previous| previous + 1)
    }

    /// Publishes a snapshot built under an epoch [`Self::open_epoch`] opened.
    fn publish(&self, snapshot: CsrAdjacency) {
        #[cfg(test)]
        {
            self.stats.builds.fetch_add(1, Ordering::Relaxed);
            self.stats
                .work
                .fetch_add(snapshot.slots(), Ordering::Relaxed);
        }
        self.snapshot.store(Some(Arc::new(snapshot)));
    }

    /// Drops the snapshot: the lists are about to be rewritten wholesale
    /// (`remap_ids`), and a rebuild that then failed must not leave the old
    /// node numbering published.
    pub(crate) fn invalidate(&mut self) {
        self.snapshot.store(None);
    }

    /// Rebuild accounting so far.
    #[cfg(test)]
    pub(crate) fn stats(&self) -> CsrStats {
        CsrStats {
            builds: self.stats.builds.load(Ordering::Relaxed),
            work: self.stats.work.load(Ordering::Relaxed),
            writes: self.stats.writes.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
#[path = "csr_adjacency_tests.rs"]
mod tests;
