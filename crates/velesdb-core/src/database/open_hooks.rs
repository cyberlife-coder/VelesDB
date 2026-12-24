//! Test hooks at the points where a create, a delete and an open of a
//! collection found on disk can be raced, and counters of what they did.
//!
//! Compiled for tests only. A hook is armed for the calling thread and
//! runs once, on that thread, when the operation reaches its point; the
//! guard its arming returns disarms it, and fails the test if the point
//! was never reached (`crate::hook_guard`).

use std::cell::Cell;

use crate::hook_guard::{Armed, Slot};

/// A point an operation on a collection name reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum At {
    /// A create found its name free and counted itself under the cap; it
    /// has not made the directory yet.
    NameFree,
    /// A create made its staging directory, and the collection's directory
    /// in it, claimed.
    DirectoryMade,
    /// A create built its collection in its staging directory, its
    /// `config.json` durable, and is about to rename it onto the name.
    Built,
    /// A create renamed its collection onto the name, and is about to
    /// remove its staging directory and open the collection.
    Published,
    /// A collection is about to be put in its registry.
    Registering,
    /// A delete is about to move the collection's directory aside.
    Deleting,
    /// A flush of every collection took its handles, and is about to flush
    /// them.
    Flushing,
    /// A delete is about to rename the collection's directory aside.
    Moving,
    /// A delete moved the directory aside and is about to give the name
    /// back, then remove the moved directory.
    Unregistering,
    /// A getter looked at the directory of its name and is about to claim
    /// it.
    Claiming,
}

/// What an operation does that a test counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counted {
    /// A `config.json` read from a collection directory.
    ConfigReads,
    /// A failed open logged at error level.
    FailuresLogged,
    /// A getter refused because its directory is open under another name,
    /// logged.
    RefusalsLogged,
}

/// A step on disk a test makes fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// A delete's rename of the collection's directory aside.
    MoveAside,
    /// The removal of a leftover: a directory a delete moved aside.
    RemoveLeftover,
}

thread_local! {
    static FAIL: Cell<Option<Step>> = const { Cell::new(None) };
    static HOOK: Slot<(At, Box<dyn FnOnce()>)> = const { Slot::new() };
    static COUNTS: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
}

/// Arms `hook` to run once, on this thread, when an operation reaches
/// `at`.
pub(crate) fn run_once_at(at: At, hook: impl FnOnce() + 'static) -> Armed {
    Slot::required(
        &HOOK,
        "a point of a create, delete or open",
        (at, Box::new(hook)),
    )
}

/// Called by the operation at the point `at`.
pub(crate) fn reached(at: At) {
    let hook = HOOK.with(|slot| slot.take_if(|(armed_at, _)| *armed_at == at));
    if let Some((_, hook)) = hook {
        hook();
    }
}

/// Makes the next `step` this thread takes fail, once.
pub(crate) fn fail_next(step: Step) {
    FAIL.with(|fail| fail.set(Some(step)));
}

/// Called by the operation before `step`: the error a test asked for.
pub(crate) fn refused(step: Step) -> std::io::Result<()> {
    let armed = FAIL.with(Cell::take);
    if armed == Some(step) {
        return Err(std::io::Error::other(format!("test: {step:?} refused")));
    }
    FAIL.with(|fail| fail.set(armed));
    Ok(())
}

/// Called by the operation for each thing it does that is counted.
pub(crate) fn count(what: Counted) {
    COUNTS.with(|counts| {
        let mut now = counts.get();
        now[what as usize] += 1;
        counts.set(now);
    });
}

/// How many times this thread did `what` since the last
/// [`reset_counts`].
pub(crate) fn counted(what: Counted) -> usize {
    COUNTS.with(|counts| counts.get()[what as usize])
}

pub(crate) fn reset_counts() {
    COUNTS.with(|counts| counts.set([0; 3]));
}
