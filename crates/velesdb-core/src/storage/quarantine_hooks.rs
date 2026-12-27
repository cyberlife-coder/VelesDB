//! A test's hook into a quarantine (`storage::quarantine`): run once, on
//! the thread that set it, when the bytes an open keeps are written and
//! fsynced and their directory is not synced yet. Armed through a guard
//! (`crate::hook_guard`).

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static WRITTEN: Slot<Box<dyn FnOnce()>> = const { Slot::new() };
}

/// Runs `look` the next time a quarantine on this thread has written its
/// bytes. A test whose open kept none fails when it drops the guard.
pub(crate) fn on_written(look: impl FnOnce() + 'static) -> Armed {
    let what = "a quarantine whose bytes are written";
    Slot::required(&WRITTEN, what, Box::new(look))
}

pub(super) fn written() {
    let look = WRITTEN.with(Slot::take);
    if let Some(look) = look {
        look();
    }
}
