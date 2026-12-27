//! Tests for the base-layer CSR state: per-node freshness, the reader-side
//! rebuild threshold over live nodes, and what a failed build leaves behind.

use super::{
    CsrState, NodeId, CSR_REBUILD_DIRTY_DIVISOR, CSR_REBUILD_MIN_DIRTY, CSR_RETRY_AFTER_REFRESHES,
};
use parking_lot::RwLock;
use std::sync::atomic::Ordering;

type Lists = Vec<RwLock<Vec<NodeId>>>;

/// `nodes` empty lists, as a presized base layer holds them.
fn empty(nodes: usize) -> Lists {
    (0..nodes).map(|_| RwLock::new(Vec::new())).collect()
}

/// A write as `Layer` performs it: mutate, then stamp, under the list lock.
fn write(lists: &[RwLock<Vec<NodeId>>], state: &CsrState, node: NodeId, push: NodeId) {
    let mut list = lists[node].write();
    list.push(push);
    state.mark_written(node, true);
    drop(list);
}

/// A ring of `nodes` written through the write path (node `i` links to
/// `i + 1`), so every node is live.
fn ring(nodes: usize) -> (Lists, CsrState) {
    let lists = empty(nodes);
    let state = CsrState::with_nodes(nodes);
    for node in 0..nodes {
        write(&lists, &state, node, (node + 1) % nodes);
    }
    (lists, state)
}

fn served(state: &CsrState, node: NodeId) -> Option<Vec<u32>> {
    let snapshot = state.snapshot()?;
    state.serve(&snapshot, node).map(<[u32]>::to_vec)
}

fn dirty(state: &CsrState) -> u64 {
    state.dirty_nodes.load(Ordering::Relaxed)
}

#[test]
fn a_write_landing_during_a_build_is_never_served_stale() {
    let (lists, state) = ring(4);
    // The build reads node 0's list, releases it, and goes on; a writer
    // then lands on node 0 before the build publishes.
    let built = state.rebuild_observed(&lists, |node| {
        if node == 2 {
            write(&lists, &state, 0, 3);
        }
    });

    assert!(built);
    assert_eq!(
        served(&state, 0),
        None,
        "the missed write must not be served"
    );
    assert_eq!(served(&state, 1), Some(vec![2]));
}

#[test]
fn a_write_after_publish_sends_only_that_node_to_the_lock_path() {
    let (lists, state) = ring(8);
    assert!(state.rebuild(&lists));
    write(&lists, &state, 3, 7);

    assert_eq!(served(&state, 3), None);
    for node in (0..8).filter(|&n| n != 3) {
        assert_eq!(served(&state, node), Some(vec![((node + 1) % 8) as u32]));
    }
}

#[test]
fn a_node_appended_after_the_build_is_not_served() {
    let (mut lists, mut state) = ring(4);
    assert!(state.rebuild(&lists));
    lists.push(RwLock::new(Vec::new()));
    state.ensure_nodes(5);
    write(&lists, &state, 4, 0);

    assert_eq!(served(&state, 4), None);
}

#[test]
fn an_exhausted_epoch_refuses_to_build_and_keeps_judging_by_stamp() {
    let (lists, state) = ring(4);
    assert!(state.rebuild(&lists));
    state.exhaust_epochs();
    write(&lists, &state, 1, 3);

    assert!(!state.rebuild(&lists), "no epoch is left to open");
    assert_eq!(served(&state, 1), None);
    assert_eq!(served(&state, 0), Some(vec![1]));
}

#[test]
fn readers_rebuild_only_past_the_dirty_fraction() {
    let nodes = 1_024;
    let (lists, state) = ring(nodes);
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
fn a_node_is_marked_dirty_once_per_epoch_however_often_it_is_written() {
    let (lists, state) = ring(4);
    write(&lists, &state, 0, 2);
    write(&lists, &state, 0, 3);
    let counts = state.stats();
    assert_eq!(
        (counts.writes, counts.dirty_marks),
        (6, 4),
        "a rewrite was marked"
    );

    assert!(state.rebuild(&lists));
    write(&lists, &state, 0, 1);
    write(&lists, &state, 0, 2);
    let counts = state.stats();
    assert_eq!(
        (counts.writes, counts.dirty_marks),
        (8, 5),
        "the next epoch marks the node once again"
    );
}

#[test]
fn writes_below_the_floor_do_not_rebuild() {
    let (lists, state) = ring(16);
    state.refresh(&lists);
    assert!(state.snapshot().is_none());
}

#[test]
fn a_presized_capacity_neither_raises_the_threshold_nor_the_build_cost() {
    // The default `HnswParams` presize: 100 000 slots, a few of them live.
    let capacity = 100_000;
    let lists = empty(capacity);
    let state = CsrState::with_nodes(capacity);
    let floor = CSR_REBUILD_MIN_DIRTY as usize;
    for node in 0..floor {
        write(&lists, &state, node, 0);
    }
    state.refresh(&lists);
    let first = state.stats();
    assert_eq!(first.builds, 1);
    // One offset plus one neighbor per live node, plus the leading offset.
    assert_eq!(
        first.work,
        2 * floor as u64 + 1,
        "the build copied dead slots"
    );

    for node in floor..2 * floor {
        write(&lists, &state, node, 0);
    }
    state.refresh(&lists);
    assert_eq!(
        state.stats().builds,
        2,
        "the threshold followed the capacity, not the live nodes"
    );
    let probe = state.probe(&lists);
    assert_eq!((probe.served, probe.populated), (2 * floor, 2 * floor));
    assert_eq!(
        probe.stamp_chunks, 1,
        "stamps were allocated for dead slots"
    );
}

#[test]
fn a_write_that_leaves_a_list_empty_does_not_make_its_node_live() {
    let capacity = 100_000;
    let lists = empty(capacity);
    let state = CsrState::with_nodes(capacity);
    state.mark_written(capacity - 1, false);
    assert_eq!(state.probe(&lists).live, 0, "an empty slot became live");

    write(&lists, &state, 9, 0);
    assert_eq!(state.probe(&lists).live, 10);
}

#[test]
fn every_attempt_opens_its_own_epoch_and_restores_the_dirty_count_once() {
    let (lists, state) = ring(CSR_REBUILD_MIN_DIRTY as usize);
    let before = state.epoch.load(Ordering::Relaxed);
    for attempt in 1..=2 {
        let held = lists[5].write();
        assert!(!state.rebuild(&lists));
        drop(held);
        assert_eq!(state.epoch.load(Ordering::Relaxed), before + attempt);
        assert_eq!(
            dirty(&state),
            CSR_REBUILD_MIN_DIRTY,
            "restored once, exactly"
        );
    }

    assert!(state.rebuild(&lists));
    assert_eq!(state.snapshot().map(|s| s.epoch), Some(before + 3));
    assert_eq!(served(&state, 7), Some(vec![8]));
}

#[test]
fn nodes_written_after_a_contended_build_are_served_by_the_next_due_one() {
    let nodes = 1_024;
    let (lists, state) = ring(nodes);
    let held = lists[5].write();
    state.refresh(&lists);
    drop(held);
    assert_eq!((state.stats().attempts, state.stats().builds), (1, 0));
    // The leading offset, then an offset and one id for each of nodes 0..5.
    assert_eq!(
        state.stats().work,
        11,
        "the abandoned attempt's copy went uncounted"
    );

    // Every node is written again between the abandoned attempt and the
    // next one: a retry that reused the abandoned epoch stamped them all
    // with the epoch it then published, and served none of them.
    for node in 0..nodes {
        write(&lists, &state, node, node);
    }
    state.refresh(&lists);
    assert_eq!(
        state.stats().builds,
        1,
        "the next due refresh did not build"
    );
    let probe = state.probe(&lists);
    assert_eq!((probe.served, probe.populated), (nodes, nodes));
}

#[test]
fn a_contended_build_backs_off_instead_of_retrying_on_every_refresh() {
    let lists = empty(1_024);
    let state = CsrState::with_nodes(1_024);
    let floor = CSR_REBUILD_MIN_DIRTY as usize;
    for node in 0..floor {
        write(&lists, &state, node, 0);
    }
    let held = lists[5].write();
    state.refresh(&lists);
    assert_eq!(state.stats().attempts, 1);
    for _ in 0..CSR_RETRY_AFTER_REFRESHES {
        state.refresh(&lists);
    }
    assert_eq!(state.stats().attempts, 1, "a refresh retried at once");
    state.refresh(&lists);
    assert_eq!(state.stats().attempts, 2, "the skip count is bounded");
    drop(held);

    // Another threshold's worth of dirtied nodes retries without waiting.
    for node in floor..2 * floor {
        write(&lists, &state, node, 0);
    }
    state.refresh(&lists);
    assert_eq!(state.stats().attempts, 3);
    assert_eq!(state.stats().builds, 1);
}

/// Two readers find the same rebuild due; the second reaches the build lock
/// only once the first has published.
#[test]
fn a_refresh_that_comes_after_the_build_it_wanted_does_not_build_again() {
    let (lists, state) = ring(CSR_REBUILD_MIN_DIRTY as usize);
    assert!(state.due(), "both readers find a rebuild due");
    state.refresh(&lists);
    let first = state.stats();
    assert_eq!((first.attempts, first.builds), (1, 1));

    state.refresh_admitted(&lists);
    let second = state.stats();
    assert_eq!(
        (second.attempts, second.work),
        (first.attempts, first.work),
        "the late reader copied the graph again"
    );
}

/// As above, but the first reader's build met a contended list: the late
/// reader keeps to the back-off that failure set.
#[test]
fn a_refresh_that_comes_after_a_contended_build_backs_off_too() {
    let (lists, state) = ring(CSR_REBUILD_MIN_DIRTY as usize);
    assert!(state.due(), "both readers find a rebuild due");
    let held = lists[5].write();
    state.refresh(&lists);
    state.refresh_admitted(&lists);
    drop(held);
    assert_eq!(
        state.stats().attempts,
        1,
        "the late reader tried again at once"
    );
}

#[cfg(target_pointer_width = "64")]
#[test]
fn an_id_past_u32_stops_the_attempts_until_a_reset() {
    let (lists, mut state) = ring(CSR_REBUILD_MIN_DIRTY as usize);
    write(&lists, &state, 3, u32::MAX as usize + 1);
    state.refresh(&lists);
    for _ in 0..4 * CSR_RETRY_AFTER_REFRESHES {
        state.refresh(&lists);
    }
    assert_eq!(
        state.stats().attempts,
        1,
        "a build that cannot succeed retried"
    );
    assert!(state.snapshot().is_none());

    lists[3].write().pop();
    state.reset(lists.len());
    assert!(state.rebuild(&lists));
}

#[test]
fn a_reset_restarts_epochs_and_stamps() {
    let (lists, mut state) = ring(8);
    assert!(state.rebuild(&lists));
    state.exhaust_epochs();
    write(&lists, &state, 2, 0);
    assert!(!state.rebuild(&lists));

    state.reset(lists.len());
    assert!(state.snapshot().is_none(), "the reset kept a snapshot");
    assert!(state.rebuild(&lists));
    let probe = state.probe(&lists);
    assert_eq!((probe.served, probe.populated), (8, 8));
    assert_eq!(served(&state, 2), Some(vec![3, 0]));
}
