//! Makes a look at a file, or a read of a log, fail, for the tests of `storage/presence.rs`.

use std::cell::Cell;
use std::io;
use std::path::Path;

use crate::hook_guard::{Armed, Slot};

thread_local! {
    static LOOK: Slot<(&'static str, Cell<usize>)> = const { Slot::new() };
    static READ: Slot<Cell<usize>> = const { Slot::new() };
    static PAYLOADS_READ: Cell<usize> = const { Cell::new(0) };
}

/// How many payloads this thread has asked its stores for.
pub(crate) fn payloads_read() -> usize {
    PAYLOADS_READ.with(Cell::get)
}

/// The next look this thread takes at a file of this `name` fails with
/// the system's I/O error.
pub(crate) fn at_the_next_look(name: &'static str) -> Armed {
    at_a_look_after(name, 0)
}

/// The look this thread takes at a file of this `name` after `looks`
/// others fails with the system's I/O error.
pub(crate) fn at_a_look_after(name: &'static str, looks: usize) -> Armed {
    Slot::required(&LOOK, "a look at a file", (name, Cell::new(looks)))
}

/// The read of a log this thread does after `reads` others fails with the
/// system's I/O error.
pub(crate) fn after_reads(reads: usize) -> Armed {
    Slot::required(&READ, "a read of a log", Cell::new(reads))
}

pub(super) fn refused_read() -> io::Result<()> {
    match READ.with(|slot| slot.take_if(is_now)) {
        Some(_) => Err(io::Error::from_raw_os_error(5)),
        None => Ok(()),
    }
}

/// Counts `left` down; whether it was at its end.
fn is_now(left: &Cell<usize>) -> bool {
    let before = left.get();
    left.set(before.saturating_sub(1));
    before == 0
}

/// A read of a payload: counted, then refused as a look at the file of this
/// name is.
pub(crate) fn refused_payload() -> io::Result<()> {
    PAYLOADS_READ.with(|read| read.set(read.get() + 1));
    refused(Path::new("a payload"))
}

pub(crate) fn refused(path: &Path) -> io::Result<()> {
    let here = |(name, left): &(&'static str, Cell<usize>)| {
        path.file_name().is_some_and(|file| file == *name) && is_now(left)
    };
    match LOOK.with(|slot| slot.take_if(here)) {
        // EIO on Unix, ERROR_ACCESS_DENIED on Windows.
        Some(_) => Err(io::Error::from_raw_os_error(5)),
        None => Ok(()),
    }
}
