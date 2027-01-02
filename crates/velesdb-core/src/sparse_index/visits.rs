//! Counts the posting lists a removal visits on this thread.

use std::cell::Cell;

thread_local!(static LISTS: Cell<usize> = const { Cell::new(0) });

pub(super) fn count() {
    LISTS.set(LISTS.get() + 1);
}

/// The lists visited by `run`.
pub(crate) fn of(run: impl FnOnce()) -> usize {
    let before = LISTS.get();
    run();
    LISTS.get() - before
}
