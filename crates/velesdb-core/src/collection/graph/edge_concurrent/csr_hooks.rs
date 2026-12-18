//! Test hooks in the rebuild of the edge store's read snapshots, and in the
//! check of their validity: points where a test runs code while a rebuild
//! or a check is in progress, and a fault that fails a CSR rebuild.
//!
//! Compiled for tests only. A hook is armed for the calling thread and
//! runs once, on that thread; the guard its arming returns disarms it, and
//! fails the test if a required hook was never reached
//! (`crate::hook_guard`).

use crate::error::{Error, Result};
use crate::hook_guard::{Armed, Slot};

/// A point a rebuild reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum At {
    /// The rebuild cleared the dirty flag and is about to read the shards.
    Starting,
    /// The rebuild read the shards and built its snapshot, which is not
    /// installed yet.
    ShardsRead,
    /// A full rebuild read the edges and built its clustered snapshot,
    /// which is not installed yet.
    ClusteredRead,
    /// A reader asking whether a snapshot is current found no rebuild
    /// running, and is about to read the stale flag.
    NoneRunning,
}

thread_local! {
    static HOOK: Slot<(At, Box<dyn FnOnce()>)> = const { Slot::new() };
    static FAIL: Slot<()> = const { Slot::new() };
}

/// Arms `hook` to run once, on this thread, when a rebuild reaches `at`.
pub(crate) fn run_once_at(at: At, hook: impl FnOnce() + 'static) -> Armed {
    Slot::required(&HOOK, "a point of a CSR rebuild", (at, Box::new(hook)))
}

/// Makes the next rebuild on this thread fail before it reads the shards.
pub(crate) fn fail_next_rebuild() -> Armed {
    Slot::required(&FAIL, "a CSR rebuild that fails", ())
}

/// Called by a rebuild at the point `at`.
pub(crate) fn reached(at: At) {
    let hook = HOOK.with(|slot| slot.take_if(|(armed_at, _)| *armed_at == at));
    if let Some((_, hook)) = hook {
        hook();
    }
}

/// Called by a rebuild before it reads the shards.
pub(crate) fn rebuild_starts() -> Result<()> {
    reached(At::Starting);
    if FAIL.with(Slot::take).is_some() {
        return Err(Error::SnapshotBuildFailed(
            "test: the rebuild failed".to_string(),
        ));
    }
    Ok(())
}
