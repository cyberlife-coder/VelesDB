//! A test's hooks into a ranked walk (`collection/search/ranked.rs`), each
//! run on the thread that set it, with no storage guard held:
//!
//! - [`on_guard_release`]: each time the walk releases the storage guards
//!   between two holds — where a write racing the walk lands;
//! - [`on_prefilter_built`]: once, when a walk has asked the secondary
//!   indexes for its prefilter bitmap and has not yet taken a storage guard
//!   — where a write the bitmap does not describe lands before the walk's
//!   first hold.
//!
//! Each is armed through a guard (`crate::hook_guard`) and disarmed with it.

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static ON_RELEASE: Slot<Box<dyn FnMut()>> = const { Slot::new() };
    static ON_PREFILTER: Slot<Box<dyn FnOnce()>> = const { Slot::new() };
}

/// Runs `hook` each time a ranked walk on this thread releases the storage
/// guards between two holds, for as long as the guard returned lives.
pub(crate) fn on_guard_release(hook: impl FnMut() + 'static) -> Armed {
    let what = "a ranked walk that releases its storage guards";
    Slot::optional(&ON_RELEASE, what, Box::new(hook))
}

/// The walk released the storage guards: the hook [`on_guard_release`] set
/// runs here, with its slot free — it may run a walk of its own.
pub(super) fn guards_released() {
    ON_RELEASE.with(|slot| slot.lend(|hook| hook()));
}

/// Runs `hook` once, the next time a walk on this thread has asked the
/// secondary indexes for its prefilter bitmap. A test whose walk never
/// built one fails when it drops the guard.
pub(crate) fn on_prefilter_built(hook: impl FnOnce() + 'static) -> Armed {
    let what = "a ranked walk that built its prefilter";
    Slot::required(&ON_PREFILTER, what, Box::new(hook))
}

/// The prefilter bitmap is built: the hook [`on_prefilter_built`] set runs
/// here.
pub(super) fn prefilter_built() {
    let hook = ON_PREFILTER.with(Slot::take);
    if let Some(hook) = hook {
        hook();
    }
}
