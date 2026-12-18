//! The one validity protocol of the edge store's read snapshots: the CSR
//! snapshot and the clustered neighbour snapshot of a
//! `ConcurrentEdgeStore` are each built from the shards, and each lags
//! every write made after its build read them.
//!
//! Each has a [`SnapshotValidity`]:
//!
//! - a write marks it stale once the shards hold the write
//!   ([`SnapshotValidity::mark_stale`]);
//! - a rebuild counts itself started, clears the flag, then reads the
//!   shards and installs its snapshot under the build lock, and counts
//!   itself ended ([`Rebuilding`]). One that installs nothing — it failed,
//!   or panicked — sets the flag it cleared again before it ends;
//! - a reader takes the installed snapshot as current only when as many
//!   rebuilds ended as started, then the flag is clear, then none started
//!   since ([`SnapshotValidity::is_current`]); otherwise it reads the
//!   shards.
//!
//! The type is built on `crate::sync`: under `cfg(loom)` its atomics and
//! its build lock are loom's, and the loom models run this very type
//! (`validity_loom_tests`).

use crate::sync::{AtomicBool, AtomicU64, Mutex, Ordering};

/// Whether a read snapshot holds every write that completed, and the lock
/// its rebuilds install under. See the module.
pub(crate) struct SnapshotValidity {
    /// Set by a write once the shards hold it; cleared by a rebuild before
    /// it reads them, so a write that lands during the read sets it again.
    stale: AtomicBool,
    /// The rebuilds that started, counted before they clear `stale`.
    started: AtomicU64,
    /// The rebuilds that ended, counted after one that installed nothing
    /// set `stale` again.
    ended: AtomicU64,
    /// Held by a rebuild from before it reads the shards until its snapshot
    /// is installed: rebuilds install in the order they read, so one that
    /// read earlier never replaces the snapshot of one that read later.
    /// Taken with no lock of the edge store held.
    build: Mutex<()>,
}

impl SnapshotValidity {
    /// The validity of a snapshot built from the empty store: current.
    pub(crate) fn new() -> Self {
        Self {
            stale: AtomicBool::new(false),
            started: AtomicU64::new(0),
            ended: AtomicU64::new(0),
            build: Mutex::new(()),
        }
    }

    /// Marks the snapshot stale. A write calls this once the shards hold
    /// it, never before: a rebuild that cleared the flag in between would
    /// read the shards without the write and leave the flag clear.
    ///
    /// A swap, as every change of the flag is: read-modify-writes take
    /// effect in one order, so a mark that comes after a rebuild's clear
    /// is the flag's last value, and a clear that comes after a mark reads
    /// it and synchronizes with the write behind it.
    pub(crate) fn mark_stale(&self) {
        self.stale.swap(true, Ordering::AcqRel);
    }

    /// Whether a write marked the snapshot stale since a rebuild cleared
    /// the flag: what a lazy rebuild checks before it begins.
    pub(crate) fn is_marked_stale(&self) -> bool {
        self.stale.load(Ordering::Acquire)
    }

    /// Whether the installed snapshot holds every write that completed
    /// before this call: as many rebuilds ended as started, then the flag
    /// clear, then still none started since the count was read.
    ///
    /// The last check is what makes the answer safe. A rebuild clears the
    /// flag before it reads the shards, so the flag alone is clear for as
    /// long as the rebuild runs while the snapshot is still the old one;
    /// but the rebuild counted itself started before it cleared the flag,
    /// so a clear flag read here that such a rebuild left is seen together
    /// with its start, and the recheck of `started` answers `false`. The
    /// order of the first two reads decides only how often a reader that
    /// races a rebuild falls back to the shards, not whether it is right.
    pub(crate) fn is_current(&self) -> bool {
        let ended = self.ended.load(Ordering::Acquire);
        let started = self.started.load(Ordering::Acquire);
        if started != ended {
            return false;
        }
        #[cfg(test)]
        super::csr_hooks::reached(super::csr_hooks::At::NoneRunning);
        !self.stale.load(Ordering::Acquire) && self.started.load(Ordering::Acquire) == started
    }

    /// A rebuild begins: counted started before it touches the flag.
    pub(crate) fn begin(&self) -> Rebuilding<'_> {
        self.started.fetch_add(1, Ordering::AcqRel);
        Rebuilding {
            validity: self,
            owes_a_snapshot: false,
        }
    }
}

/// A rebuild in progress ([`SnapshotValidity::begin`]): counted ended when
/// it is dropped. Dropped owing a snapshot — it cleared a set flag, or was
/// asked for a full rebuild, and installed nothing — it sets the flag
/// again before it counts itself ended: the snapshot is still stale, and
/// the next reader reads the shards, or rebuilds.
pub(crate) struct Rebuilding<'a> {
    validity: &'a SnapshotValidity,
    owes_a_snapshot: bool,
}

impl Rebuilding<'_> {
    /// Clears the flag; `true` when it was set — the snapshot is stale and
    /// this rebuild owes a new one.
    pub(crate) fn clear_stale_flag(&mut self) -> bool {
        self.owes_a_snapshot = self.validity.stale.swap(false, Ordering::AcqRel);
        self.owes_a_snapshot
    }

    /// Clears the flag for a rebuild its caller asked for whatever the flag
    /// says — after a load, a flush, a bulk write. It owes a snapshot
    /// either way: a store filled without a write that set the flag has a
    /// snapshot that lacks its edges, and a rebuild that ends without
    /// installing one must not leave that snapshot looking current.
    ///
    /// A swap, as [`Self::clear_stale_flag`] does it, never a plain store:
    /// the swap reads the last write's mark and synchronizes with it, so
    /// the read that follows sees that write in the shards. A store could
    /// overwrite the mark without seeing the write behind it, read the
    /// shards without it, and leave a snapshot that lacks it current
    /// ([`SnapshotValidity::mark_stale`]).
    pub(crate) fn clear_stale_flag_for_a_full_rebuild(&mut self) {
        self.validity.stale.swap(false, Ordering::AcqRel);
        self.owes_a_snapshot = true;
    }

    /// Runs `read_and_install` — which reads the shards and installs the
    /// snapshot it built from them — under the build lock; once it
    /// answers `Ok`, the rebuild owes nothing. An `Err` installed nothing,
    /// and is returned: the rebuild still owes its snapshot.
    pub(crate) fn build<E>(
        &mut self,
        read_and_install: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let building = lock(&self.validity.build);
        let installed = read_and_install();
        drop(building);
        if installed.is_ok() {
            self.owes_a_snapshot = false;
        }
        installed
    }
}

impl Drop for Rebuilding<'_> {
    fn drop(&mut self) {
        if self.owes_a_snapshot {
            self.validity.stale.swap(true, Ordering::AcqRel);
        }
        self.validity.ended.fetch_add(1, Ordering::AcqRel);
    }
}

/// The build lock, held.
#[cfg(not(loom))]
fn lock(build: &Mutex<()>) -> impl Sized + '_ {
    build.lock()
}

/// The build lock, held; a panic of a rebuild that held it poisons
/// nothing the next one reads.
#[cfg(loom)]
fn lock(build: &Mutex<()>) -> impl Sized + '_ {
    build
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(all(test, not(loom)))]
#[path = "validity_tests.rs"]
mod validity_tests;

#[cfg(all(test, loom))]
#[path = "validity_loom_tests.rs"]
mod validity_loom_tests;
