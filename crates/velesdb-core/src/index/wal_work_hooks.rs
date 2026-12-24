//! What a replay costs, counted in bytes looked at, for the tests that hold
//! it to the length of its log (`wal_work_tests.rs`).

thread_local! {
    static DONE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn add(bytes: usize) {
    DONE.with(|done| done.set(done.get() + bytes + 1));
}

/// What `replay` costs.
pub(crate) fn of(replay: impl FnOnce()) -> usize {
    DONE.with(|done| done.set(0));
    replay();
    DONE.with(std::cell::Cell::get)
}
