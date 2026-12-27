//! Tests for `CsrState`: who builds a snapshot, when, and what a caller that
//! waited for a build is given.

use super::super::{ConcurrentEdgeStore, CSR_REBUILD_WRITE_THRESHOLD};
use crate::collection::graph::GraphEdge;
use std::sync::Barrier;
use std::time::Duration;

/// Edges 1 -> 1001, 1 -> 1002, ...: the next `count` ones.
fn fan_out(store: &ConcurrentEdgeStore, count: u64) {
    let first = store.max_edge_id().map_or(1, |id| id + 1);
    for id in first..first + count {
        let edge = GraphEdge::new(id, 1, 1_000 + id, "FAN").expect("test: valid edge");
        store.add_edge(edge).expect("test: add edge");
    }
}

/// A store of 4 shards with `count` edges out of node 1 (shard 1), none of
/// them in a snapshot.
fn fan(count: u64) -> ConcurrentEdgeStore {
    let store = ConcurrentEdgeStore::with_shards(4).expect("test: 4 shards");
    fan_out(&store, count);
    store
}

#[test]
fn a_build_is_due_at_the_threshold_and_counts_from_the_last_build() {
    let store = fan(CSR_REBUILD_WRITE_THRESHOLD - 1);
    assert!(store.traversal_snapshot().is_none(), "one write short");
    fan_out(&store, 1);
    assert!(store.traversal_snapshot().is_some(), "rebuilt, and current");

    fan_out(&store, CSR_REBUILD_WRITE_THRESHOLD - 1);
    assert!(
        store.traversal_snapshot().is_none(),
        "one write short again"
    );
    fan_out(&store, 1);
    assert!(store.traversal_snapshot().is_some());
}

#[test]
fn a_traversal_does_not_build_while_another_build_runs() {
    let store = fan(CSR_REBUILD_WRITE_THRESHOLD);
    let mut seen = 0;
    store.rebuild_csr_observed(|_| {
        assert!(store.csr.due(), "control: it would build otherwise");
        assert!(store.traversal_snapshot().is_none(), "reads the shards");
        assert_eq!(store.csr.latest().edge_count(), 0, "nothing published");
        seen += 1;
    });
    assert_eq!(seen, 4, "once per shard");
}

#[test]
fn a_caller_without_a_fallback_is_given_a_snapshot_with_its_own_write() {
    let store = fan(1);
    let ready = Barrier::new(2);
    std::thread::scope(|scope| {
        let mut waiting = None;
        store.rebuild_csr_observed(|shard| {
            if shard != 1 {
                return;
            }
            // Node 1's shard is read: this build will not hold the write.
            fan_out(&store, 1);
            let waiter = waiting.insert(scope.spawn(|| {
                ready.wait();
                store.get_csr_snapshot().degree(1)
            }));
            ready.wait();
            // Room for a caller that does not wait to answer from the
            // snapshot published before this build. One that waits cannot
            // finish here, so no schedule fails a correct one.
            for _ in 0..10_000 {
                if waiter.is_finished() {
                    break;
                }
                std::thread::yield_now();
            }
        });
        let degree = waiting.expect("test: shard 1 was read").join();
        assert_eq!(degree.expect("test: no panic"), 2);
    });
}

#[test]
fn a_current_snapshot_is_not_built_again() {
    let store = fan(1);
    let _ = store.get_csr_snapshot();
    let mut read = 0;
    store.build_read_snapshot_observed(|_| read += 1);
    assert_eq!(read, 0, "no shard is read again");
    assert!(store.has_read_snapshot());
    assert_eq!(store.get_neighbors(1), [1_001]);
}

/// A build that panics publishes nothing and gives its lock back: the
/// snapshot stays outdated, and the next caller builds it.
#[test]
fn a_build_that_panics_leaves_the_next_caller_to_build() {
    let store = fan(1);
    let panicking = std::panic::AssertUnwindSafe(|| {
        store.build_read_snapshot_observed(|_| panic!("test: the build panics"));
    });
    assert!(std::panic::catch_unwind(panicking).is_err(), "control");
    assert!(!store.csr_is_authoritative(), "outdated, and known to be");
    assert!(!store.has_read_snapshot());
    assert_eq!(store.get_csr_snapshot().degree(1), 1, "built again");
    assert!(store.csr_is_authoritative());
}

#[test]
fn the_neighbor_index_lists_a_target_once_per_source() {
    let store = fan(3);
    let twin = GraphEdge::new(50, 1, 1_002, "TWIN").expect("test: valid edge");
    store.add_edge(twin).expect("test: add edge");
    store
        .add_edge(GraphEdge::new(51, 2, 1_002, "FAN").expect("test: valid edge"))
        .expect("test: add edge");
    store.build_read_snapshot();
    assert_eq!(store.get_neighbors(1), [1_001, 1_002, 1_003]);
    assert_eq!(store.get_neighbors(2), [1_002]);
    assert!(store.get_neighbors(3).is_empty());
}

/// A build that runs while a write is under way must not pass for one that
/// holds it: a writer counts its change after making it, never before.
#[test]
fn a_write_overtaken_by_a_build_is_still_seen() {
    let edge = || GraphEdge::new(900, 1, 1_900, "FAN").expect("test: valid edge");
    assert_seen_after_an_overtaking_build("add", 4, |store| {
        store.add_edge(edge()).expect("test: add edge");
    });
    assert_seen_after_an_overtaking_build("batch", 4, |store| {
        assert_eq!(store.add_edges_batch(vec![edge()]), 1);
    });
    assert_seen_after_an_overtaking_build("remove", 2, |store| assert!(store.remove_edge(2)));
    assert_seen_after_an_overtaking_build("node", 0, |store| store.remove_node_edges(1));
}

/// Parks `write` on `edge_ids`, before it changes a shard, runs a whole build,
/// lets the write finish, and expects `degree` edges out of node 1.
fn assert_seen_after_an_overtaking_build(
    name: &str,
    degree: usize,
    write: impl Fn(&ConcurrentEdgeStore) + Sync,
) {
    let store = fan(3);
    std::thread::scope(|scope| {
        let parked = store.edge_ids.read();
        let writer = scope.spawn(|| write(&store));
        // Room for a writer that counts first to do so. A correct one is
        // parked whatever the schedule, so none fails it.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!writer.is_finished(), "control: `{name}` is parked");
        store.build_read_snapshot();
        drop(parked);
        writer.join().expect("test: no panic");
    });
    let reads = [
        store.get_neighbors(1).len(),
        store.outgoing_degree(1),
        store.traverse_bfs(1, 1).len() - 1,
        store.get_csr_snapshot().degree(1),
    ];
    assert_eq!(reads, [degree; 4], "`{name}` is seen by every read");
}
