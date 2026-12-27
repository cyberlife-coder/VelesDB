//! Every way to lock a graph's layers records `LockRank::Layers`, and only
//! for as long as the lock is held.

use crate::distance::DistanceMetric;
use crate::index::hnsw::native::graph::locking::{holds_lock, LockRank};
use crate::index::hnsw::native::{CachedSimdDistance, NativeHnsw};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn graph() -> NativeHnsw<CachedSimdDistance> {
    NativeHnsw::new(
        CachedSimdDistance::new(DistanceMetric::Euclidean, 2),
        24,
        100,
        8,
    )
}

#[test]
fn a_layers_read_guard_holds_its_rank_until_dropped() {
    let g = graph();
    let layers = g.layers.read();
    assert!(holds_lock(LockRank::Layers), "a read recorded no rank");
    drop(layers);
    assert!(!holds_lock(LockRank::Layers), "the rank outlived the read");
}

#[test]
fn a_layers_write_guard_holds_its_rank_until_dropped() {
    let g = graph();
    let layers = g.layers.write();
    assert!(holds_lock(LockRank::Layers), "a write recorded no rank");
    drop(layers);
    assert!(!holds_lock(LockRank::Layers), "the rank outlived the write");
}

/// A thread whose closure panicked under the lock no longer holds the lock,
/// so it must not keep the rank: every later acquisition on that thread
/// would be judged against it.
#[test]
fn a_panic_under_the_layers_lock_releases_its_rank() {
    let g = graph();
    let caught = catch_unwind(AssertUnwindSafe(|| {
        g.with_layers_read(|_| panic!("test: under the layers lock"));
    }));
    assert!(caught.is_err());
    assert!(!holds_lock(LockRank::Layers), "the rank outlived the panic");
}
