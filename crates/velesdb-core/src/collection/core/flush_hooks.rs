//! A test's hook into a flush: fails the vector storage's flush step on the
//! thread that set it, as a full disk or an I/O error would. Armed through
//! a guard (`crate::hook_guard`) and disarmed with it.

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static FAIL_VECTOR_FLUSH: Slot<()> = const { Slot::new() };
}

/// Fails every vector storage flush a flush on this thread runs, for as
/// long as the guard returned lives.
pub(crate) fn fail_vector_flush() -> Armed {
    Slot::optional(&FAIL_VECTOR_FLUSH, "vector storage flushes that fail", ())
}

/// `flushed`, or an injected failure when the test asked for one.
pub(crate) fn vector_flush(flushed: std::io::Result<()>) -> std::io::Result<()> {
    if FAIL_VECTOR_FLUSH.with(Slot::is_armed) {
        return Err(std::io::Error::other("test: vector storage flush failed"));
    }
    flushed
}
