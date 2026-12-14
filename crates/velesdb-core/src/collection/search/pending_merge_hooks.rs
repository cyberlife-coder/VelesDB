//! A test's hooks into a merge (`Collection::index_current`): one run once a
//! chunk's vectors are read and before they are inserted, where a delete or
//! an upsert racing the merge would land if the merge let go of storage in
//! between; one that fails the read of chosen ids; one that has the graph
//! refuse a batch holding a chosen id. All are thread-local: a merge runs on
//! the thread that asked for it. Each is armed through a guard
//! (`crate::hook_guard`) and disarmed with it.

use crate::hook_guard::{Armed, Slot};
use crate::index::hnsw::index::UnlessIndexed;
use std::cell::Cell;

thread_local! {
    static AFTER_READ: Slot<Box<dyn FnOnce()>> = const { Slot::new() };
    static UNREADABLE: Slot<Vec<u64>> = const { Slot::new() };
    static REFUSED_IN_A_BATCH: Slot<Vec<u64>> = const { Slot::new() };
    static GUARD_HOLDS: Cell<usize> = const { Cell::new(0) };
}

/// Runs `hook` the next time a merge on this thread has read its vectors.
/// A test whose merge never read any fails when it drops the guard.
pub(crate) fn set_after_read(hook: impl FnOnce() + 'static) -> Armed {
    let what = "a merge that has read its vectors";
    Slot::required(&AFTER_READ, what, Box::new(hook))
}

pub(crate) fn after_read() {
    let hook = AFTER_READ.with(Slot::take);
    if let Some(hook) = hook {
        hook();
    }
}

/// Fails every read of `ids` a merge on this thread makes, for as long as
/// the guard returned lives.
pub(crate) fn set_unreadable(ids: &[u64]) -> Armed {
    let what = "reads of a merge that fail";
    Slot::optional(&UNREADABLE, what, ids.to_vec())
}

/// Has the graph refuse, for as long as the guard returned lives, every
/// batch of more than one pair that a merge on this thread inserts and
/// that holds one of `ids`.
pub(crate) fn set_refused_in_a_batch(ids: &[u64]) -> Armed {
    let what = "batches of a merge the graph refuses";
    Slot::optional(&REFUSED_IN_A_BATCH, what, ids.to_vec())
}

/// The number of chunks — each read and inserted under one storage guard —
/// merges on this thread have inserted.
pub(crate) fn guard_holds() -> usize {
    GUARD_HOLDS.with(Cell::get)
}

pub(crate) fn read(
    id: u64,
    read: std::io::Result<Option<Vec<f32>>>,
) -> std::io::Result<Option<Vec<f32>>> {
    if UNREADABLE.with(|slot| slot.read(|ids| ids.contains(&id))) == Some(true) {
        return Err(std::io::Error::other(format!("test: id {id} unreadable")));
    }
    read
}

/// The graph's answer to a batch the test has it refuse, else `None`.
pub(crate) fn insert(present: &[(u64, Vec<f32>)]) -> Option<UnlessIndexed> {
    GUARD_HOLDS.with(|holds| holds.set(holds.get() + 1));
    let refused = REFUSED_IN_A_BATCH.with(|slot| {
        slot.read(|refused| {
            present.len() > 1 && present.iter().any(|(id, _)| refused.contains(id))
        })
    });
    (refused == Some(true)).then(|| UnlessIndexed {
        settled: Vec::new(),
        refused: present.iter().map(|&(id, _)| id).collect(),
        error: Some(crate::error::Error::Internal("test: batch refused".into())),
    })
}
