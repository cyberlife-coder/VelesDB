//! A test's hooks into a flush, on the thread that set them: one fails the
//! vector storage's flush step, as a full disk or an I/O error would; one
//! runs a closure once the edge snapshot is written and the edge WAL is
//! not emptied yet; one runs a closure once a sparse snapshot is published
//! and the sparse WAL does not drop what it holds yet. Each is armed through a guard (`crate::hook_guard`)
//! and disarmed with it.

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static FAIL_VECTOR_FLUSH: Slot<()> = const { Slot::new() };
    static EDGE_SNAPSHOT_SAVED: Slot<Box<dyn FnOnce()>> = const { Slot::new() };
    static SPARSE_SNAPSHOT_PUBLISHED: Slot<Box<dyn FnOnce()>> = const { Slot::new() };
}

/// Runs `hook` in the next flush on this thread that writes an edge
/// snapshot, once the snapshot is written and before the edge WAL is
/// emptied. A test whose flush wrote none fails when it drops the guard.
pub(crate) fn on_edge_snapshot_saved(hook: impl FnOnce() + 'static) -> Armed {
    let what = "a flush that wrote its edge snapshot";
    Slot::required(&EDGE_SNAPSHOT_SAVED, what, Box::new(hook))
}

/// Runs the closure [`on_edge_snapshot_saved`] set on this thread, once.
pub(crate) fn edge_snapshot_saved() {
    let hook = EDGE_SNAPSHOT_SAVED.with(Slot::take);
    if let Some(hook) = hook {
        hook();
    }
}

/// Runs `hook` in the next flush on this thread that publishes a sparse
/// snapshot, once the snapshot is published and before the sparse WAL drops
/// the entries it holds. A test whose flush published none fails when it
/// drops the guard.
pub(crate) fn on_sparse_snapshot_published(hook: impl FnOnce() + 'static) -> Armed {
    let what = "a flush that published a sparse snapshot";
    Slot::required(&SPARSE_SNAPSHOT_PUBLISHED, what, Box::new(hook))
}

/// Runs the closure [`on_sparse_snapshot_published`] set on this thread,
/// once.
pub(crate) fn sparse_snapshot_published() {
    let hook = SPARSE_SNAPSHOT_PUBLISHED.with(Slot::take);
    if let Some(hook) = hook {
        hook();
    }
}

/// Fails every vector storage flush a flush on this thread runs, for as
/// long as the guard returned lives.
pub(crate) fn fail_vector_flush() -> Armed {
    Slot::optional(&FAIL_VECTOR_FLUSH, "vector storage flushes that fail", ())
}

/// `flushed`, or an injected failure when the test asked for one.
pub(crate) fn vector_flush(flushed: std::io::Result<()>) -> std::io::Result<()> {
    if FAIL_VECTOR_FLUSH.with(|slot| slot.read(|()| ())).is_some() {
        return Err(std::io::Error::other("test: vector storage flush failed"));
    }
    flushed
}
