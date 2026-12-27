//! The lock that keeps a data directory to one database.
//!
//! It is held until the file is closed, and never unlocked by hand: a `flock`
//! lasts until every copy of the descriptor is closed, and a forked process has
//! one. Unlocking would take the lock from that process too, which may still
//! have the database open.

use std::fs::File;
use std::io;
use std::time::{Duration, Instant};

/// How long the start of a process may keep a copy of a file just closed.
const STARTING: Duration = Duration::from_millis(250);

/// Between two attempts.
const POLL: Duration = Duration::from_millis(5);

/// Locks `file`, or says after a short wait that another has it.
///
/// The wait is for a database just closed: a process that starts another one
/// hands it a copy of each descriptor, and that copy keeps the lock until the
/// new process runs its program.
///
/// # Errors
///
/// The error of the system, when another holder has the lock or the file
/// cannot be locked.
pub(super) fn acquire(file: &File) -> io::Result<()> {
    acquire_within(file, STARTING)
}

fn acquire_within(file: &File, wait: Duration) -> io::Result<()> {
    let asked = Instant::now();
    loop {
        match fs2::FileExt::try_lock_exclusive(file) {
            Err(error) if is_held(&error) && asked.elapsed() < wait => {
                std::thread::sleep(POLL);
            }
            outcome => return outcome,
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
