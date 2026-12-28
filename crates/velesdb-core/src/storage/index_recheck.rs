//! Whether the next open compares every stored vector with the saved index.
//!
//! An open brings the saved index to what is stored for the rows the vector
//! log names, and for those only. So a row the log does not name must be
//! saved in the index as it is stored, and three things break that:
//!
//! - the log is emptied, by an open or a compaction, before the index that
//!   follows it is saved;
//! - the index is saved while a row is being written: it may hold a vector of
//!   a write then refused, whose records leave the log, or the older of two;
//! - records of the log cannot be read, so what they named is not known.
//!
//! Whoever does one of the first two asks for the comparison before
//! ([`IndexRecheck::ask`]), and the request goes once the index is saved with
//! no write running ([`IndexRecheck::answered`]). It is a file, so it outlives
//! the process that stopped in between.

use std::io;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use super::atomic_write::{atomic_write, sync_parent_directory};
use super::presence::is_there;

/// The file that asks, empty, in the collection's directory.
pub(crate) const FILE: &str = "index.recheck";

/// The request to compare every row, of one collection directory.
///
/// Its lock is a leaf: nothing is taken while it is held.
pub(crate) struct IndexRecheck {
    file: PathBuf,
    state: Mutex<State>,
}

struct State {
    /// How many times it was asked for by this process.
    asked: u64,
    /// Whether the file is there, durably.
    there: bool,
}

/// One request, to say later that it was answered.
#[must_use = "a request nobody answers has the next open compare every row"]
pub(crate) struct Request(u64);

impl IndexRecheck {
    /// The one of the directory `dir`.
    ///
    /// # Errors
    ///
    /// The I/O error of looking for the file.
    pub(super) fn of(dir: &Path) -> io::Result<Self> {
        let file = dir.join(FILE);
        let there = is_there(&file)?;
        if there {
            sync_parent_directory(&file)?;
        }
        let state = Mutex::new(State { asked: 0, there });
        Ok(Self { file, state })
    }

    /// Whether it is asked for.
    pub(crate) fn is_asked(&self) -> bool {
        self.state.lock().there
    }

    /// Asks for it, durably once this returns.
    ///
    /// # Errors
    ///
    /// The I/O error of writing the file: what was to follow must not.
    pub(crate) fn ask(&self) -> io::Result<Request> {
        let mut state = self.state.lock();
        if !state.there {
            atomic_write(&self.file, &[])?;
            state.there = true;
        }
        state.asked += 1;
        Ok(Request(state.asked))
    }

    /// The last request made, for an open that did what it asks.
    pub(crate) fn last(&self) -> Request {
        Request(self.state.lock().asked)
    }

    /// Withdraws `request`, the index saved holding what is stored for every
    /// row the log does not name. One made since stays.
    ///
    /// # Errors
    ///
    /// The I/O error of removing the file.
    pub(crate) fn answered(&self, request: &Request) -> io::Result<()> {
        let mut state = self.state.lock();
        if state.there && state.asked == request.0 {
            match std::fs::remove_file(&self.file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => state.there = false,
            }
        }
        drop(state);
        Ok(())
    }
}

#[cfg(test)]
#[path = "index_recheck_tests.rs"]
mod tests;
