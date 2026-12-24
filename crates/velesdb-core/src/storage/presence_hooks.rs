//! Makes a look at a file, or a read of a log, fail, for the tests of `storage/presence.rs`.

use std::cell::Cell;
use std::io;
use std::path::Path;

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static LOOK: Slot<&'static str> = const { Slot::new() };
    static READ: Slot<Cell<usize>> = const { Slot::new() };
}

/// The next look this thread takes at a file of this `name` fails with
/// the system's I/O error.
pub(crate) fn at_the_next_look(name: &'static str) -> Armed {
    Slot::required(&LOOK, "a look at a file", name)
}

/// The read of a log this thread does after `reads` others fails with the
/// system's I/O error.
pub(crate) fn after_reads(reads: usize) -> Armed {
    Slot::required(&READ, "a read of a log", Cell::new(reads))
}

pub(super) fn refused_read() -> io::Result<()> {
    let now = |left: &Cell<usize>| {
        let before = left.get();
        left.set(before.saturating_sub(1));
        before == 0
    };
    match READ.with(|slot| slot.take_if(now)) {
        Some(_) => Err(io::Error::from_raw_os_error(5)),
        None => Ok(()),
    }
}

pub(crate) fn refused(path: &Path) -> io::Result<()> {
    let here = |name: &&'static str| path.file_name().is_some_and(|file| file == *name);
    match LOOK.with(|slot| slot.take_if(here)) {
        // EIO on Unix, ERROR_ACCESS_DENIED on Windows.
        Some(_) => Err(io::Error::from_raw_os_error(5)),
        None => Ok(()),
    }
}
