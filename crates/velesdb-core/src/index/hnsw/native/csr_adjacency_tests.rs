//! Tests for the base-layer CSR state: per-node freshness and the reader-side
//! rebuild threshold.

use super::{CsrAdjacency, CsrState, NodeId, CSR_REBUILD_DIRTY_DIVISOR, CSR_REBUILD_MIN_DIRTY};
use parking_lot::RwLock;
use std::sync::atomic::Ordering;

/// A ring: node `i` links to `i + 1`.
fn ring(nodes: usize) -> Vec<RwLock<Vec<NodeId>>> {
    (0..nodes)
        .map(|i| RwLock::new(vec![(i + 1) % nodes]))
        .collect()
}

/// A write as `Layer` performs it: mutate, then stamp, under the list lock.
fn write(lists: &[RwLock<Vec<NodeId>>], state: &CsrState, node: NodeId, push: NodeId) {
    let mut list = lists[node].write();
    list.push(push);
    state.mark_written(node);
    drop(list);
}

fn served(state: &CsrState, node: NodeId) -> Option<Vec<u32>> {
    let snapshot = state.snapshot()?;
    state.serve(&snapshot, node).map(<[u32]>::to_vec)
}

#[test]
fn a_write_landing_during_a_build_is_never_served_stale() {
    let lists = ring(4);
    let state = CsrState::with_nodes(4);
    // A build opens its epoch and reads every list...
    let epoch = state.open_epoch().expect("an epoch is available");
    let snapshot = CsrAdjacency::build(&lists, epoch).expect("uncontended build");
    // ...a writer lands on a list it already read...
    write(&lists, &state, 2, 0);
    // ...and only then does the build publish.
    state.publish(snapshot);

    assert_eq!(
        served(&state, 2),
        None,
        "the missed write must not be served"
    );
    assert_eq!(served(&state, 1), Some(vec![2]));
}

#[test]
fn a_write_after_publish_sends_only_that_node_to_the_lock_path() {
    let lists = ring(8);
    let state = CsrState::with_nodes(8);
    assert!(state.rebuild(&lists));
    write(&lists, &state, 3, 7);

    assert_eq!(served(&state, 3), None);
    for node in (0..8).filter(|&n| n != 3) {
        assert_eq!(served(&state, node), Some(vec![((node + 1) % 8) as u32]));
    }
}

#[test]
fn a_node_appended_after_the_build_is_not_served() {
    let mut lists = ring(4);
    let mut state = CsrState::with_nodes(4);
    assert!(state.rebuild(&lists));
    lists.push(RwLock::new(vec![0]));
    state.ensure_nodes(5);

    assert_eq!(served(&state, 4), None);
}

#[test]
fn an_exhausted_epoch_refuses_to_build_and_keeps_judging_by_stamp() {
    let lists = ring(4);
    let state = CsrState::with_nodes(4);
    assert!(state.rebuild(&lists));
    state.epoch.store(u32::MAX, Ordering::Release);
    write(&lists, &state, 1, 3);

    assert!(!state.rebuild(&lists), "no epoch is left to open");
    assert_eq!(served(&state, 1), None);
    assert_eq!(served(&state, 0), Some(vec![1]));
}

#[test]
fn a_contended_list_fails_the_build_and_keeps_the_dirty_count() {
    let lists = ring(CSR_REBUILD_MIN_DIRTY as usize);
    let state = CsrState::with_nodes(lists.len());
    for node in 0..lists.len() {
        write(&lists, &state, node, 0);
    }
    let held = lists[5].write();
    state.refresh(&lists);
    assert!(state.snapshot().is_none());
    drop(held);

    state.refresh(&lists);
    assert!(
        state.snapshot().is_some(),
        "the retry saw the same dirty count"
    );
}

#[test]
fn readers_rebuild_only_past_the_dirty_fraction() {
    let nodes = 1_024;
    let lists = ring(nodes);
    let state = CsrState::with_nodes(nodes);
    assert!(state.rebuild(&lists));
    let due = nodes as u64 / CSR_REBUILD_DIRTY_DIVISOR;
    assert!(
        due > CSR_REBUILD_MIN_DIRTY,
        "the fraction, not the floor, decides"
    );

    for node in 0..due as usize - 1 {
        write(&lists, &state, node, 0);
        // Rewriting a dirty node does not bring the rebuild closer.
        write(&lists, &state, node, 0);
    }
    state.refresh(&lists);
    assert_eq!(state.stats().builds, 1);

    write(&lists, &state, due as usize, 0);
    state.refresh(&lists);
    assert_eq!(state.stats().builds, 2);
    assert_eq!(served(&state, 0), Some(vec![1, 0, 0]));
}

#[test]
fn writes_below_the_floor_do_not_rebuild() {
    let lists = ring(16);
    let state = CsrState::with_nodes(16);
    for node in 0..16 {
        write(&lists, &state, node, 0);
    }
    state.refresh(&lists);
    assert!(state.snapshot().is_none());
}
