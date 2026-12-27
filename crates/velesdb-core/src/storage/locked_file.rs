//! A file this process holds an exclusive lock on.

use std::fs::File;
use std::io;
use std::ops::Deref;

/// A file under an exclusive lock, which the drop gives back.
///
/// It is given back rather than left to the closing of the file: a `flock`
/// lasts until every copy of the descriptor is closed, and a process that
/// starts another one hands it a copy of each until the new one runs its
/// program. A lock left to the closing outlives its holder by that time, and
/// whoever opens the file again is refused.
pub(crate) struct LockedFile(File);

impl LockedFile {
    /// Takes the lock without waiting for it.
    ///
    /// # Errors
    ///
    /// The error of the system, when another holder has the lock or the file
    /// cannot be locked.
    pub(crate) fn lock(file: File) -> io::Result<Self> {
        fs2::FileExt::try_lock_exclusive(&file)?;
        Ok(Self(file))
    }
}

impl Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        // Refused, the closing of the file still gives the lock back.
        if let Err(error) = fs2::FileExt::unlock(&self.0) {
            tracing::warn!(%error, "a file lock is left to the closing of its file");
        }
    }
}

#[cfg(test)]
#[path = "locked_file_tests.rs"]
mod tests;
