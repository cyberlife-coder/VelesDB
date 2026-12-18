//! Loom models of the validity protocol of the edge store's read
//! snapshots, run against the production [`SnapshotValidity`]: under
//! `cfg(loom)` its atomics and its build lock are loom's (`crate::sync`).
//! Only the snapshot and the shards are stand-ins — `edges` counts the
//! writes the shards hold, `snapshot` the writes the installed snapshot
//! was built from.
//!
//! ```bash
//! LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test -p velesdb-core --features loom,persistence validity_loom -- --test-threads=1
//! ```

use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::sync::Arc;
use loom::thread;

use super::SnapshotValidity;

struct Store {
    edges: AtomicUsize,
    snapshot: AtomicUsize,
    validity: SnapshotValidity,
}

impl Store {
    fn new() -> Self {
        Self {
            edges: AtomicUsize::new(0),
            snapshot: AtomicUsize::new(0),
            validity: SnapshotValidity::new(),
        }
    }

    /// A write: the shards, then the flag (`ConcurrentEdgeStore::add_edge`).
    fn add_edge(&self) {
        self.edges.fetch_add(1, Ordering::AcqRel);
        self.validity.mark_stale();
    }

    /// The read of the shards and the install; `install` false fails.
    fn read_and_install(&self, install: bool) -> Result<(), ()> {
        if !install {
            return Err(());
        }
        let read = self.edges.load(Ordering::Acquire);
        self.snapshot.store(read, Ordering::Release);
        Ok(())
    }

    /// `ConcurrentEdgeStore::ensure_csr_fresh`.
    fn lazy_rebuild(&self, install: bool) {
        if !self.validity.is_marked_stale() {
            return;
        }
        let mut rebuilding = self.validity.begin();
        if rebuilding.clear_stale_flag() {
            let _ = rebuilding.build(|| self.read_and_install(install));
        }
    }

    /// `ConcurrentEdgeStore::build_read_snapshot`, for one snapshot.
    fn full_rebuild(&self) {
        let mut rebuilding = self.validity.begin();
        rebuilding.clear_stale_flag_for_a_full_rebuild();
        let _ = rebuilding.build(|| self.read_and_install(true));
    }

    /// A reader that saw `written` writes complete: a snapshot it takes for
    /// current holds them.
    fn check(&self, written: usize) {
        if self.validity.is_current() {
            assert!(
                self.snapshot.load(Ordering::Acquire) >= written,
                "a current snapshot lacks a write that completed"
            );
        }
    }
}

/// A write, a lazy rebuild — one that installs, one that fails — and a
/// reader: a snapshot the reader takes for current holds every write it
/// saw complete.
#[test]
fn a_current_snapshot_holds_every_completed_write() {
    for install in [true, false] {
        loom::model(move || {
            let store = Arc::new(Store::new());
            let written = Arc::new(AtomicUsize::new(0));
            let (s, w) = (Arc::clone(&store), Arc::clone(&written));
            let writer = thread::spawn(move || {
                s.add_edge();
                w.store(1, Ordering::Release);
            });
            let s = Arc::clone(&store);
            let rebuilder = thread::spawn(move || s.lazy_rebuild(install));

            store.check(written.load(Ordering::Acquire));
            writer.join().unwrap();
            rebuilder.join().unwrap();
            store.check(1);
        });
    }
}

/// A write, a full rebuild and a lazy one: the build lock installs them in
/// the order they read, and the full rebuild's clear of the flag — a swap,
/// which sees the write behind the mark it clears, and is seen by a mark
/// that comes after it — never leaves a snapshot that lacks the write
/// looking current.
#[test]
fn a_full_rebuild_and_a_lazy_one_install_in_the_order_they_read() {
    loom::model(|| {
        let store = Arc::new(Store::new());
        let written = Arc::new(AtomicUsize::new(0));
        let (s, w) = (Arc::clone(&store), Arc::clone(&written));
        let writer = thread::spawn(move || {
            s.add_edge();
            w.store(1, Ordering::Release);
        });
        let s = Arc::clone(&store);
        let full = thread::spawn(move || s.full_rebuild());
        let s = Arc::clone(&store);
        let lazy = thread::spawn(move || s.lazy_rebuild(true));

        store.check(written.load(Ordering::Acquire));
        writer.join().unwrap();
        full.join().unwrap();
        lazy.join().unwrap();
        store.check(1);
    });
}
