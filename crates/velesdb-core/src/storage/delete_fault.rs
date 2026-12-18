//! The vector store's fault seam for a delete, for the tests of a delete
//! whose first store refuses it.

use std::cell::Cell;

thread_local! {
    static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
}

/// Makes the next delete batch of a vector store on this thread fail its
/// flush, once its frames are written; the guard clears the fault on drop
/// if no delete consumed it.
pub(crate) fn fail_next_vector_delete_flush() -> Armed {
    FAIL_NEXT.with(|fail| fail.set(true));
    Armed
}

/// Whether the delete batch now flushing is the one armed to fail,
/// consuming the fault.
pub(crate) fn vector_delete_flush_fails() -> bool {
    FAIL_NEXT.with(|fail| fail.replace(false))
}

/// An armed fault, cleared on drop.
pub(crate) struct Armed;

impl Drop for Armed {
    fn drop(&mut self) {
        FAIL_NEXT.with(|fail| fail.set(false));
    }
}
