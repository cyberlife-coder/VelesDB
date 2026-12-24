//! Makes a look at a file fail, for the tests of `storage/presence.rs`.

use std::io;
use std::path::Path;

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static LOOK: Slot<&'static str> = const { Slot::new() };
}

/// The next look this thread takes at a file of this `name` fails with
/// the system's I/O error.
pub(crate) fn at_the_next_look(name: &'static str) -> Armed {
    Slot::required(&LOOK, "a look at a file", name)
}

pub(super) fn refused(path: &Path) -> io::Result<()> {
    let here = |name: &&'static str| path.file_name().is_some_and(|file| file == *name);
    match LOOK.with(|slot| slot.take_if(here)) {
        // EIO on Unix, ERROR_ACCESS_DENIED on Windows.
        Some(_) => Err(io::Error::from_raw_os_error(5)),
        None => Ok(()),
    }
}
