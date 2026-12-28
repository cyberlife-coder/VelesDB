//! The lock that keeps a data directory to one database, and a collection's
//! directory to one handle.
//!
//! It is held until the file is closed, and never unlocked by hand: a `flock`
//! lasts until every copy of the descriptor is closed, and a forked process has
//! one. Unlocking would take the lock from that process too, which may still
//! have the directory open.

use std::fs::File;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the start of a process may keep a copy of a file just closed.
pub(crate) const STARTING: Duration = Duration::from_millis(250);

/// Between two attempts.
const POLL: Duration = Duration::from_millis(5);

/// Locks the file at `path`, made where there is none; `None` when another
/// holder still has it after `wait`.
///
/// The wait is for a directory just closed: a process that starts another one
/// hands it a copy of each descriptor, and that copy keeps the lock until the
/// new process runs its program, [`STARTING`] at most.
///
/// # Errors
///
/// The error of the system, with the path, when the file cannot be opened, or
/// cannot be locked at all: some file systems have no lock.
pub(crate) fn acquire(path: &Path, wait: Duration) -> io::Result<Option<File>> {
    let locked = || {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(acquire_within(&file, wait)?.then_some(file))
    };
    locked().map_err(|error: io::Error| {
        let why = format!("{} cannot be locked: {error}", path.display());
        io::Error::new(error.kind(), why)
    })
}

fn acquire_within(file: &File, wait: Duration) -> io::Result<bool> {
    let asked = Instant::now();
    loop {
        match fs2::FileExt::try_lock_exclusive(file) {
            Ok(()) => return Ok(true),
            Err(error) if !is_held(&error) => return Err(error),
            Err(_) if asked.elapsed() >= wait => return Ok(false),
            Err(_) => std::thread::sleep(POLL),
        }
    }
}

/// Whether another holder is why the lock was refused.
fn is_held(error: &io::Error) -> bool {
    error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

#[cfg(test)]
#[path = "dir_lock_tests.rs"]
mod tests;
