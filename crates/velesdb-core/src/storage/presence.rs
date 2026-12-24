//! Whether something is at a path, where the answer decides what an open, a
//! replay, a flush or a delete does.
//!
//! `Path::exists` answers `false` for a file that is there and cannot be
//! looked at — an I/O error, a missing permission. Taken for a fresh
//! directory, the rows of that file are gone from the open, and the next
//! flush writes their absence down. So nothing in this crate asks it: a path
//! that cannot be looked at is an error, and only `NotFound` means nothing
//! is there. `presence_tests.rs` reads the sources for it.

use std::io;
use std::path::Path;

/// What was found at a path, `None` when nothing is there.
///
/// # Errors
///
/// The I/O error of a path that cannot be looked at.
pub(crate) fn present<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The length of the file `path` leads to, `None` when nothing is there.
///
/// # Errors
///
/// As [`present`].
pub(crate) fn len_of(path: &Path) -> io::Result<Option<u64>> {
    Ok(present(look_at(path))?.map(|found| found.len()))
}

/// Whether `path` leads to something. A link that leads nowhere does not.
///
/// # Errors
///
/// As [`present`].
pub(crate) fn is_there(path: &Path) -> io::Result<bool> {
    Ok(present(look_at(path))?.is_some())
}

/// Whether an entry is at `path`: a link that leads nowhere is one.
///
/// # Errors
///
/// As [`present`].
pub(crate) fn is_entry(path: &Path) -> io::Result<bool> {
    #[cfg(test)]
    fault::refused(path)?;
    Ok(present(std::fs::symlink_metadata(path))?.is_some())
}

/// Fills `buf` from `log`; `false` when the log ends before it is full. A
/// log a crash tore ends so, and its reader keeps what is before; one that
/// could not be read there may be whole.
///
/// # Errors
///
/// The I/O error of a read that failed otherwise.
pub(crate) fn read_or_end(log: &mut impl io::Read, buf: &mut [u8]) -> io::Result<bool> {
    #[cfg(test)]
    fault::refused_read()?;
    match log.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether `error` is the system's, of a file that is there and could not
/// be read, rather than what the bytes read say, or that there is no file.
/// Only the latter two are an index to build again: what could not be read
/// may be whole.
pub(crate) fn is_system_failure(error: &io::Error) -> bool {
    if error.raw_os_error().is_some() {
        return error.kind() != io::ErrorKind::NotFound;
    }
    let wrapped = error.get_ref().and_then(|e| e.downcast_ref());
    matches!(wrapped, Some(crate::Error::Io(inner)) if is_system_failure(inner))
}

fn look_at(path: &Path) -> io::Result<std::fs::Metadata> {
    #[cfg(test)]
    fault::refused(path)?;
    std::fs::metadata(path)
}

#[cfg(test)]
#[path = "presence_hooks.rs"]
pub(crate) mod fault;
