//! Test hook in the move aside of a sparse index: a fault that fails the
//! move at one of its files, as a rename that fails or a process that
//! stops there would leave it.
//!
//! Compiled for tests only. The fault is armed for the calling thread and
//! fires once; the guard its arming returns disarms it, and fails the test
//! if the move never reached the file (`crate::hook_guard`).

use std::path::Path;

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static FAIL_AT: Slot<String> = const { Slot::new() };
}

/// Makes the next move aside on this thread fail when it gets to the file
/// named `file_name`, before it renames it.
pub(crate) fn fail_the_move_at(file_name: &str) -> Armed {
    Slot::required(
        &FAIL_AT,
        "a sparse index file whose move aside fails",
        file_name.to_string(),
    )
}

/// Called by a move aside before it renames `file`.
pub(crate) fn moving(file: &Path) -> std::io::Result<()> {
    let name = file.file_name().map(|name| name.to_string_lossy());
    let hit = FAIL_AT.with(|slot| slot.take_if(|armed| name.as_deref() == Some(armed.as_str())));
    match hit {
        Some(_) => Err(std::io::Error::other("test: the move aside failed here")),
        None => Ok(()),
    }
}
