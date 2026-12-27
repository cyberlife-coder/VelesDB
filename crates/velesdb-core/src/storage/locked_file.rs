//! A file this process holds an exclusive lock on.

use std::fs::File;
use std::io;
use std::ops::Deref;
use std::time::{Duration, Instant};

/// How long the start of a process may keep a copy of a file just closed.
const STARTING: Duration = Duration::from_millis(250);

/// Between two attempts.
const POLL: Duration = Duration::from_millis(5);

/// A file under an exclusive lock, held until it is closed.
///
/// A `flock` lasts until every copy of the descriptor is closed, and a forked
/// process has one. It is therefore never unlocked: that would take the lock
/// from the other process too, which may still have the database open.
pub(crate) struct LockedFile(File);

impl LockedFile {
    /// Takes the lock, or says after a short wait that another has it.
    ///
    /// The wait is for a file its holder has closed: a process that starts
    /// another one hands it a copy of each descriptor, and that copy keeps the
    /// lock until the new process runs its program.
    ///
    /// # Errors
    ///
    /// The error of the system, when another holder has the lock or the file
    /// cannot be locked.
    pub(crate) fn lock(file: File) -> io::Result<Self> {
        Self::lock_within(file, STARTING)
    }

    fn lock_within(file: File, wait: Duration) -> io::Result<Self> {
        let asked = Instant::now();
        loop {
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => return Ok(Self(file)),
                Err(error) if is_held(&error) && asked.elapsed() < wait => {
                    std::thread::sleep(POLL);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Whether another holder is why the lock was refused.
fn is_held(error: &io::Error) -> bool {
    error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

impl Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

#[cfg(test)]
#[path = "locked_file_tests.rs"]
mod tests;
