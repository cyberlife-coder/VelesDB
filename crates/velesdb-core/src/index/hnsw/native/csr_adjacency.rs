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
//! whether a read may use the snapshot. Every build first opens an epoch and
//! records it in the snapshot; every write to a node's list stamps that node
//! with the current epoch *while holding the list's write lock*. A node is
//! served from the snapshot only when its stamp is older than the snapshot's
//! epoch; any other node — written since, or past the nodes the build copied
//! — is read through its lock, which stays authoritative.
//!
//! Why a write that the build missed always carries a new-enough stamp: the
//! build opens its epoch before it reads any list, and reads each list under
//! that list's read lock. A write the build did not see acquired the write
//! lock after the build released its read lock, so it observes the open
//! epoch and stamps the node with it. A write the build did see may carry an
//! older stamp, and its content is in the snapshot. No dirty flag is cleared
//! at publish time, so a write landing between a build's read and its
//! publish cannot be forgotten — the race a global "clean" flag had. Every
//! attempt opens its own epoch, published or not: a node written after an
//! abandoned attempt carries that attempt's epoch, older than the next
//! attempt's, so the next build that publishes serves it.
//!
//! # Rebuild cost: never per write, amortized over live nodes
//!
//! A write never rebuilds: an insert's own traversal consumes whatever
//! snapshot exists and reads its dirtied nodes through their locks, as every
//! read did before #2075 — so a run of inserts costs what it did then. A
//! reader ([`CsrState::refresh`], called at query entry) rebuilds once the
//! nodes dirtied since the last build reach a fixed fraction of the *live*
//! nodes ([`CSR_REBUILD_DIRTY_DIVISOR`], floored by [`CSR_REBUILD_MIN_DIRTY`]):
//! the slots up to the highest one ever given a non-empty list, never the
//! capacity the base layer is presized to. Freshness and liveness follow
//! content, not calls: a write that leaves a list as it was stamps and
//! dirties nothing, and only a non-empty list makes its node live. A build
//! copies exactly the live slots, so each published O(live + E) rebuild is
//! preceded by Ω(live) dirty marks — a node's first write in an epoch, at
//! most one per node per epoch — and the published rebuild work stays
//! linear in them: Overmars's global rebuilding (see
//! `docs/decisions/hnsw-csr-amortized-rebuild.md`). The end
//! of `insert_batch_parallel` applies the same threshold, so a bulk load
//! publishes its snapshot there and a small batch into a large graph pays
//! nothing.
//!
//! An attempt abandoned on a contended list has copied at most
//! O(live + E) too, and it is not paid for by its writes: their count goes
//! back for the next attempt. What bounds it is the backoff: after one, the
//! next attempt waits for another threshold's worth of dirtied nodes or
//! [`CSR_RETRY_AFTER_REFRESHES`] refreshes, whichever comes first, so there
//! is at most one abandoned attempt per window, never one per search. An
//! attempt that can never succeed — an id past `u32`, or no epoch left —
//! stops the attempts until the next reset; the lock path serves. A forced
//! rebuild runs only where the caller already pays O(N + E) itself:
//! `remap_ids` and graph load, which both first reset the epochs and stamps
//! under exclusive access.
//!
//! Stamps are allocated in chunks of [`STAMP_CHUNK`] nodes on a chunk's first
//! write, so their memory follows the live nodes too. Anchors stay out of the
//! snapshot on purpose (#2259): `Vec<AtomicU32>` is a separate mutation
//! channel.

use arc_swap::ArcSwapOption;
use parking_lot::{Mutex, MutexGuard, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use super::layer::NodeId;

/// Fewest nodes dirtied since the last build that justify a reader-side
/// rebuild, so a small graph is not rebuilt for every few writes.
pub(crate) const CSR_REBUILD_MIN_DIRTY: u64 = 64;

/// A reader rebuilds once the nodes dirtied since the last build reach
/// `live / CSR_REBUILD_DIRTY_DIVISOR`, or [`CSR_REBUILD_MIN_DIRTY`] if that is
/// more, `live` being the slots up to the highest one ever given a non-empty
/// list: a read-mostly graph reads fewer nodes than that through their locks,
/// and each rebuild is paid for by that many writes.
pub(crate) const CSR_REBUILD_DIRTY_DIVISOR: u64 = 8;

/// Refreshes a failed build lets pass before the next attempt, unless
/// another threshold's worth of nodes is dirtied first.
pub(crate) const CSR_RETRY_AFTER_REFRESHES: u32 = 64;

/// Nodes per stamp chunk, allocated on the chunk's first write.
pub(crate) const STAMP_CHUNK: usize = 1_024;

/// The epoch open before the first build. Stamps start at 0, below it, so a
/// node never written is clean against every snapshot.
const FIRST_EPOCH: u32 = 1;

/// Why a build did not produce a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuildError {
    /// A list was write-locked: a later attempt may succeed.
    Contended,
    /// A stored id, or the flattened size, exceeds `u32`: no attempt will
    /// succeed until the lists are rewritten.
    Overflow,
    /// Every `u32` epoch has been opened.
    Exhausted,
}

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
    /// Flattens `lists` into one CSR snapshot of `epoch`. `observe` sees
    /// each node, and the length of its list, once that list has been
    /// copied and released: the copy accounting, and a test seam.
    ///
    /// Every per-node lock is taken with `try_read`, never `read`: a build
    /// that *waits* on a neighbor list while the caller holds the `Layers`
    /// read guard closes the same lock cycle #2293 documented (writer
    /// carrying neighbor writes, blocked on `Layers`; reader holding
    /// `Layers`, blocked on the neighbor). Contention returns
    /// [`BuildError::Contended`] and readers keep the snapshot they have,
    /// node stamps deciding the rest; an id that does not fit `u32` returns
    /// [`BuildError::Overflow`] rather than publishing a truncated graph.
    fn build(
        lists: &[RwLock<Vec<NodeId>>],
        epoch: u32,
        mut observe: impl FnMut(NodeId, usize),
    ) -> Result<Self, BuildError> {
        let mut offsets = Vec::with_capacity(lists.len() + 1);
        let mut neighbors = Vec::new();
        offsets.push(0u32);
        for (node, lock) in lists.iter().enumerate() {
            let copied = {
                let list = lock.try_read().ok_or(BuildError::Contended)?;
                neighbors.reserve(list.len());
                for &id in list.iter() {
                    neighbors.push(u32::try_from(id).map_err(|_| BuildError::Overflow)?);
                }
                list.len()
            };
            offsets.push(u32::try_from(neighbors.len()).map_err(|_| BuildError::Overflow)?);
            observe(node, copied);
        }
        Ok(Self {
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
    /// Slots copied by every attempt, published or abandoned (offsets
    /// plus neighbor ids).
    pub(crate) work: u64,
    /// Writes stamped on a node.
    pub(crate) writes: u64,
    /// Dirty marks: a node's first write in an epoch, so at most one per
    /// node per epoch — the writes that brought a rebuild closer. A node
    /// written again in a later epoch is marked again.
    pub(crate) dirty_marks: u64,
    /// Builds started, published or not.
    pub(crate) attempts: u64,
}

/// What a test reads of a layer's CSR state in one call.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct CsrProbe {
    /// Rebuild accounting so far.
    pub(crate) stats: CsrStats,
    /// Populated nodes (non-empty list) a read takes from the snapshot now.
    pub(crate) served: usize,
    /// Nodes whose list is not empty: the real nodes.
    pub(crate) populated: usize,
    /// The live count the threshold and the build use.
    pub(crate) live: usize,
    /// Stamp chunks allocated.
    pub(crate) stamp_chunks: usize,
    /// Neighbor ids over every list.
    pub(crate) edges: usize,
    /// Dirty marks counted toward the next build: what the threshold reads.
    pub(crate) dirty: u64,
}

/// The counters behind [`CsrStats`]: atomics, so a write under its list
/// lock never takes a second lock to count itself.
#[cfg(test)]
#[derive(Debug, Default)]
struct StatCounters {
    builds: AtomicU64,
    work: AtomicU64,
    writes: AtomicU64,
    dirty_marks: AtomicU64,
    attempts: AtomicU64,
}

/// Per-node epoch stamps, allocated by chunk on the chunk's first write: a
/// presized base layer pays for the nodes it holds, not for its capacity.
#[derive(Debug, Default)]
struct Stamps {
    chunks: Vec<OnceLock<Box<[AtomicU32]>>>,
    nodes: usize,
}

impl Stamps {
    fn with_nodes(nodes: usize) -> Self {
        let mut stamps = Self::default();
        stamps.grow(nodes);
        stamps
    }

    fn grow(&mut self, nodes: usize) {
        if nodes > self.nodes {
            self.nodes = nodes;
            self.chunks
                .resize_with(nodes.div_ceil(STAMP_CHUNK), OnceLock::new);
        }
    }

    /// `node`'s stamp, 0 when its chunk was never written, `None` past the
    /// nodes stamped.
    #[inline]
    fn load(&self, node: NodeId) -> Option<u32> {
        if node >= self.nodes {
            return None;
        }
        let chunk = self.chunks[node / STAMP_CHUNK].get();
        Some(chunk.map_or(0, |stamps| {
            stamps[node % STAMP_CHUNK].load(Ordering::Acquire)
        }))
    }

    /// `node`'s stamp cell, allocating its chunk on first use.
    #[inline]
    fn cell(&self, node: NodeId) -> Option<&AtomicU32> {
        if node >= self.nodes {
            return None;
        }
        let chunk = self.chunks[node / STAMP_CHUNK]
            .get_or_init(|| (0..STAMP_CHUNK).map(|_| AtomicU32::new(0)).collect());
        Some(&chunk[node % STAMP_CHUNK])
    }

    /// Frees every chunk: every node is clean again.
    fn clear(&mut self) {
        for chunk in &mut self.chunks {
            chunk.take();
        }
    }
}

/// Snapshot, epoch and per-node stamps of one layer. Upper layers hold no
/// stamps and never build, so every call on them is a no-op.
#[derive(Debug)]
pub(crate) struct CsrState {
    snapshot: ArcSwapOption<CsrAdjacency>,
    /// The epoch writes stamp now; a build opens the next one.
    epoch: AtomicU32,
    /// The epoch of each node's last write, stored under its list lock.
    stamps: Stamps,
    /// One past the highest node ever given a non-empty list: the nodes a
    /// build copies and the size the rebuild threshold is a fraction of.
    live: AtomicUsize,
    /// Dirty marks since the last published build: one per node first written
    /// in an epoch, so a node written on both sides of an abandoned attempt,
    /// whose marks are handed back, counts twice. A rebuild heuristic only; no
    /// read relies on it.
    dirty_nodes: AtomicU64,
    /// After a contended build: the dirty count that allows the next attempt.
    retry_dirty: AtomicU64,
    /// After a contended build: refreshes left before the next attempt.
    retry_skip: AtomicU32,
    /// A build can no longer succeed (overflow, exhausted epochs) until the
    /// next [`Self::reset`]: the lock path serves every node written since.
    stopped: AtomicBool,
    /// Serializes builds so one reader does the O(live + E) work for all.
    build: Mutex<()>,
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
            stamps: Stamps::with_nodes(nodes),
            live: AtomicUsize::new(0),
            dirty_nodes: AtomicU64::new(0),
            retry_dirty: AtomicU64::new(0),
            retry_skip: AtomicU32::new(0),
            stopped: AtomicBool::new(false),
            build: Mutex::new(()),
            #[cfg(test)]
            stats: StatCounters::default(),
        }
    }

    /// Lets the stamps cover `nodes` nodes; a new node is never written.
    pub(crate) fn ensure_nodes(&mut self, nodes: usize) {
        self.stamps.grow(nodes);
    }

    /// Stamps `node` as written in the current epoch; `populated` says its
    /// list is not empty after the write, which is what makes a node live.
    /// The caller holds `node`'s list write lock: that is what orders the
    /// stamp against a concurrent build (see the module doc).
    #[inline]
    pub(crate) fn mark_written(&self, node: NodeId, populated: bool) {
        let Some(stamp) = self.stamps.cell(node) else {
            return;
        };
        if populated && self.live.load(Ordering::Relaxed) <= node {
            self.live.fetch_max(node + 1, Ordering::AcqRel);
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        if stamp.swap(epoch, Ordering::AcqRel) < epoch {
            self.dirty_nodes.fetch_add(1, Ordering::Relaxed);
            #[cfg(test)]
            self.stats.dirty_marks.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(test)]
        self.stats.writes.fetch_add(1, Ordering::Relaxed);
    }

    /// The published snapshot, if any. It may be older than some nodes:
    /// read it only through [`Self::serve`], and only while holding the
    /// `Layers` guard it was loaded under — [`Self::reset`] relies on it.
    #[inline]
    pub(crate) fn snapshot(&self) -> Option<Arc<CsrAdjacency>> {
        self.snapshot.load_full()
    }

    /// `node`'s list from `snapshot` when no write reached it since that
    /// snapshot's build read it; `None` sends the reader to the lock path.
    /// The single owner of "may a read use the snapshot".
    #[inline]
    pub(crate) fn serve<'a>(&self, snapshot: &'a CsrAdjacency, node: NodeId) -> Option<&'a [u32]> {
        if self.stamps.load(node)? < snapshot.epoch {
            snapshot.neighbors(node)
        } else {
            None
        }
    }

    /// Reader-side rebuild, when the nodes dirtied since the last build
    /// reach the amortization threshold and no failed build is backing off;
    /// otherwise a few atomic loads.
    pub(crate) fn refresh(&self, lists: &[RwLock<Vec<NodeId>>]) {
        if self.due() {
            self.refresh_admitted(lists);
        }
    }

    /// The rest of [`Self::refresh`] once it found a rebuild due. Asks again
    /// under the build lock: another build may have published, or failed and
    /// backed off, since that first look, and this one would then copy the
    /// graph for nothing.
    fn refresh_admitted(&self, lists: &[RwLock<Vec<NodeId>>]) {
        if let Some(building) = self.build.try_lock() {
            if self.due() {
                self.attempt(&building, lists, |_| {});
            }
        }
    }

    /// The rebuild threshold: `live / CSR_REBUILD_DIRTY_DIVISOR` dirtied
    /// nodes, floored by [`CSR_REBUILD_MIN_DIRTY`].
    fn threshold(&self) -> u64 {
        (self.live.load(Ordering::Relaxed) as u64 / CSR_REBUILD_DIRTY_DIVISOR)
            .max(CSR_REBUILD_MIN_DIRTY)
    }

    /// Whether a refresh should attempt a build now.
    fn due(&self) -> bool {
        let dirty = self.dirty_nodes.load(Ordering::Relaxed);
        if dirty < CSR_REBUILD_MIN_DIRTY || self.stopped.load(Ordering::Relaxed) {
            return false;
        }
        dirty >= self.threshold() && self.retry_allows(dirty)
    }

    /// After a contended build, a refresh attempts again only once another
    /// threshold's worth of nodes is dirtied or the skip count runs out.
    fn retry_allows(&self, dirty: u64) -> bool {
        dirty >= self.retry_dirty.load(Ordering::Relaxed)
            || self
                .retry_skip
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |s| s.checked_sub(1))
                .is_err()
    }

    /// Builds and publishes a snapshot of `lists` now. Returns `false`, and
    /// leaves the published snapshot in place, when another build holds the
    /// build lock, a list is contended, an id overflows `u32`, or the epoch
    /// is exhausted — every node keeps being judged by its stamp.
    pub(crate) fn rebuild(&self, lists: &[RwLock<Vec<NodeId>>]) -> bool {
        self.rebuild_observed(lists, |_| {})
    }

    /// [`Self::rebuild`], with `observe` called after each list is copied.
    fn rebuild_observed(&self, lists: &[RwLock<Vec<NodeId>>], observe: impl FnMut(NodeId)) -> bool {
        self.build
            .try_lock()
            .is_some_and(|building| self.attempt(&building, lists, observe))
    }

    /// One build. `_building` is the guard of [`Self::build`], held throughout.
    fn attempt(
        &self,
        _building: &MutexGuard<'_, ()>,
        lists: &[RwLock<Vec<NodeId>>],
        mut observe: impl FnMut(NodeId),
    ) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        // The count is taken before the epoch opens: a write in between
        // stamps the old epoch, so it is counted toward the next build
        // rather than lost with this one.
        let dirty = self.dirty_nodes.swap(0, Ordering::AcqRel);
        // Slots copied, published or not: the leading offset, then one
        // offset and the neighbor ids per node read.
        let mut copied = 0_u64;
        let built = self.open_epoch().and_then(|epoch| {
            copied = 1;
            let live = self.live.load(Ordering::Acquire).min(lists.len());
            CsrAdjacency::build(&lists[..live], epoch, |node, len| {
                copied += 1 + len as u64;
                observe(node);
            })
        });
        self.record_attempt(copied);
        match built {
            Ok(snapshot) => {
                self.publish(snapshot);
                true
            }
            Err(error) => {
                self.fail(error, dirty);
                false
            }
        }
    }

    /// Opens a fresh epoch for an attempt about to read the lists — every
    /// attempt, published or not, so a node written after an abandoned one
    /// is older than the next. [`BuildError::Exhausted`] once `u32` epochs
    /// run out.
    fn open_epoch(&self) -> Result<u32, BuildError> {
        self.epoch
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |e| e.checked_add(1))
            .map(|previous| previous + 1)
            .map_err(|_| BuildError::Exhausted)
    }

    /// Counts an attempt and the slots it copied, published or abandoned
    /// (tests).
    #[inline]
    fn record_attempt(&self, copied: u64) {
        #[cfg(test)]
        {
            self.stats.attempts.fetch_add(1, Ordering::Relaxed);
            self.stats.work.fetch_add(copied, Ordering::Relaxed);
        }
        #[cfg(not(test))]
        let _ = (self, copied);
    }

    /// A build failed: its dirty count goes back once, and the next attempt
    /// waits — for more writes or refreshes after contention, for a reset
    /// when no build can succeed.
    fn fail(&self, error: BuildError, dirty: u64) {
        let restored = self.dirty_nodes.fetch_add(dirty, Ordering::AcqRel) + dirty;
        if error == BuildError::Contended {
            self.retry_dirty
                .store(restored + self.threshold(), Ordering::Relaxed);
            self.retry_skip
                .store(CSR_RETRY_AFTER_REFRESHES, Ordering::Relaxed);
        } else {
            self.stopped.store(true, Ordering::Release);
        }
    }

    /// Publishes a snapshot built under the epoch [`Self::open_epoch`] gave.
    fn publish(&self, snapshot: CsrAdjacency) {
        #[cfg(test)]
        self.stats.builds.fetch_add(1, Ordering::Relaxed);
        self.retry_dirty.store(0, Ordering::Relaxed);
        self.retry_skip.store(0, Ordering::Relaxed);
        self.snapshot.store(Some(Arc::new(snapshot)));
    }

    /// Back to a fresh state over `live` nodes, once the lists were written
    /// wholesale (`remap_ids`, graph load) and before they are rebuilt: the
    /// snapshot is dropped, so a rebuild that then fails cannot leave an old
    /// node numbering published; the epochs and stamps restart, so a
    /// reordered graph can build again even after its epochs ran out; and
    /// `live` is what the lists hold, not what wrote them. Exclusive access is
    /// what makes the reset sound: no reader holds a snapshot of this layer
    /// (a snapshot is only read under the `Layers` guard it was loaded
    /// under).
    pub(crate) fn reset(&mut self, live: usize) {
        self.snapshot.store(None);
        *self.epoch.get_mut() = FIRST_EPOCH;
        self.stamps.clear();
        *self.live.get_mut() = live;
        *self.dirty_nodes.get_mut() = 0;
        *self.retry_dirty.get_mut() = 0;
        *self.retry_skip.get_mut() = 0;
        *self.stopped.get_mut() = false;
    }

    /// Drops the snapshot alone, so every read takes the lock path.
    #[cfg(test)]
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
            dirty_marks: self.stats.dirty_marks.load(Ordering::Relaxed),
            attempts: self.stats.attempts.load(Ordering::Relaxed),
        }
    }

    /// The state as a test reads it, against the `lists` it covers. Only
    /// populated nodes count as served: an empty slot proves nothing.
    #[cfg(test)]
    pub(crate) fn probe(&self, lists: &[RwLock<Vec<NodeId>>]) -> CsrProbe {
        let lengths: Vec<usize> = lists.iter().map(|list| list.read().len()).collect();
        let snapshot = self.snapshot();
        let populated = || (0..lengths.len()).filter(|&node| lengths[node] > 0);
        let served = snapshot.as_deref().map_or(0, |csr| {
            populated()
                .filter(|&node| self.serve(csr, node).is_some())
                .count()
        });
        CsrProbe {
            stats: self.stats(),
            served,
            populated: populated().count(),
            live: self.live.load(Ordering::Acquire),
            stamp_chunks: self
                .stamps
                .chunks
                .iter()
                .filter(|c| c.get().is_some())
                .count(),
            edges: lengths.iter().sum(),
            dirty: self.dirty_nodes.load(Ordering::Relaxed),
        }
    }

    /// Opens the last epoch, so no build can open another.
    #[cfg(test)]
    pub(crate) fn exhaust_epochs(&self) {
        self.epoch.store(u32::MAX, Ordering::Release);
    }
}

#[cfg(test)]
#[path = "csr_adjacency_tests.rs"]
mod tests;
