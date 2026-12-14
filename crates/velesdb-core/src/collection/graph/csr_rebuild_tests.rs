//! What the CSR snapshot is while it is being rebuilt, and after a rebuild
//! that did not finish.
//!
//! A rebuild clears the dirty flag, reads the shards, and installs its
//! snapshot. In between, the flag is clear and the snapshot is the old one.

use std::sync::Arc;

use super::edge_concurrent::csr_hooks::{fail_next_rebuild, run_once_at, At};
use super::{ConcurrentEdgeStore, GraphEdge};

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "R").expect("test: edge")
}

/// A store whose snapshot holds `1 -> 2` and is current, and which then
/// took `2 -> 3`: the snapshot is stale.
fn store_with_a_stale_snapshot() -> Arc<ConcurrentEdgeStore> {
    let store = Arc::new(ConcurrentEdgeStore::new());
    store.add_edge(edge(1, 1, 2)).expect("test: add");
    store.build_read_snapshot();
    assert!(store.csr_is_authoritative(), "test: current");
    store.add_edge(edge(2, 2, 3)).expect("test: add");
    assert!(!store.csr_is_authoritative(), "test: stale");
    store
}

/// While a rebuild runs, the snapshot is the one being replaced: it is not
/// authoritative, though the rebuild cleared the dirty flag.
#[test]
fn the_snapshot_is_not_authoritative_while_a_rebuild_replaces_it() {
    let store = store_with_a_stale_snapshot();
    let seen = Arc::new(parking_lot::Mutex::new(None));
    let (looking, keep) = (Arc::clone(&store), Arc::clone(&seen));
    let _hook = run_once_at(At::Starting, move || {
        *keep.lock() = Some((
            looking.csr_is_authoritative(),
            looking.authoritative_csr().is_some(),
        ));
    });

    let rebuilt = store.get_csr_snapshot();

    assert_eq!(rebuilt.neighbors(2), &[3], "test: the rebuild ran");
    assert_eq!(
        *seen.lock(),
        Some((false, false)),
        "during the rebuild the snapshot still lacks the edge 2 -> 3"
    );
    assert!(
        store.csr_is_authoritative(),
        "and is current once installed"
    );
}

/// A rebuild that fails installs nothing: the snapshot stays stale, is not
/// taken for current, and the next reader rebuilds it.
#[test]
fn a_rebuild_that_fails_leaves_the_snapshot_stale_for_the_next_reader() {
    let store = store_with_a_stale_snapshot();
    let failing = fail_next_rebuild();

    let stale = store.get_csr_snapshot();
    drop(failing);

    assert!(stale.neighbors(2).is_empty(), "test: nothing was installed");
    assert!(
        !store.csr_is_authoritative(),
        "the snapshot lacks an edge and must not be read as current"
    );
    assert_eq!(store.get_csr_snapshot().neighbors(2), &[3], "retried");
    assert!(store.csr_is_authoritative());
}

/// A full rebuild is asked for whatever the flag says. One that fails
/// leaves the snapshot marked stale even if nothing had marked it: the
/// caller asked because the snapshot is not what the store holds.
#[test]
fn a_full_rebuild_that_fails_marks_the_snapshot_stale() {
    let store = ConcurrentEdgeStore::new();
    store.add_edge(edge(1, 1, 2)).expect("test: add");
    store.build_read_snapshot();
    assert!(store.csr_is_authoritative(), "test: current, flag clear");
    let failing = fail_next_rebuild();

    store.build_read_snapshot();
    drop(failing);

    assert!(
        !store.csr_is_authoritative(),
        "a rebuild that installed nothing vouches for no snapshot"
    );
    assert_eq!(store.get_csr_snapshot().neighbors(1), &[2], "retried");
    assert!(store.csr_is_authoritative());
}

/// The same when the rebuild panics: the flag is put back and the rebuild
/// no longer counts as in progress.
#[test]
fn a_rebuild_that_panics_leaves_the_snapshot_stale_for_the_next_reader() {
    let store = store_with_a_stale_snapshot();
    let panicking = Arc::clone(&store);

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _hook = run_once_at(At::Starting, || panic!("test: the rebuild panics"));
        drop(panicking.get_csr_snapshot());
    }));

    assert!(outcome.is_err(), "test: the rebuild panicked");
    assert!(!store.csr_is_authoritative(), "stale, and known to be");
    assert_eq!(store.get_csr_snapshot().neighbors(2), &[3], "retried");
    assert!(
        store.csr_is_authoritative(),
        "no rebuild is counted as running"
    );
}

/// An edge added while a full rebuild reads the shards is not in its
/// snapshot. The snapshot must not be called current: the next reader
/// rebuilds and finds the edge.
#[test]
fn an_edge_added_while_a_full_rebuild_reads_the_shards_is_in_the_next_snapshot() {
    let store = Arc::new(ConcurrentEdgeStore::new());
    store.add_edge(edge(1, 1, 2)).expect("test: add");
    let adding = Arc::clone(&store);
    let _hook = run_once_at(At::ShardsRead, move || {
        adding.add_edge(edge(2, 2, 3)).expect("test: add");
    });

    store.build_read_snapshot();

    assert!(
        !store.csr_is_authoritative(),
        "the snapshot installed was read before the edge 2 -> 3 was added"
    );
    assert_eq!(store.get_csr_snapshot().neighbors(2), &[3]);
}

/// Rebuilds install in the order they read the shards: one that read
/// earlier does not replace the snapshot of one that read later.
#[test]
fn a_rebuild_does_not_install_over_one_that_read_the_shards_later() {
    let store = store_with_a_stale_snapshot();
    let other = Arc::clone(&store);
    let later = Arc::new(parking_lot::Mutex::new(None));
    let keep = Arc::clone(&later);
    let _hook = run_once_at(At::ShardsRead, move || {
        other.add_edge(edge(3, 3, 4)).expect("test: add");
        let handle = std::thread::spawn(move || {
            let snapshot = other.get_csr_snapshot();
            snapshot.neighbors(3).to_vec()
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        *keep.lock() = Some((handle.is_finished(), handle));
    });

    drop(store.get_csr_snapshot());

    let (finished_early, handle) = later.lock().take().expect("the hook ran");
    assert!(
        !finished_early,
        "the later rebuild waits for the earlier one to install"
    );
    assert_eq!(handle.join().expect("test: thread"), vec![4]);
    assert_eq!(
        store.get_csr_snapshot().neighbors(3),
        &[4],
        "the snapshot left in place is the later one"
    );
}
