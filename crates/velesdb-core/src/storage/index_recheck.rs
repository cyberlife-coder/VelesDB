//! Whether the next open compares every stored vector with the saved index.
//!
//! An open brings the saved index to what is stored for the rows the vector
//! log names, and for those only. So a row the log does not name must be
//! saved in the index as it is stored, and four things break that:
//!
//! - the log is emptied, by an open or a compaction, before the index that
//!   follows it is saved;
//! - the index is saved while a row is being written: it may hold a vector of
//!   a write then refused, whose records leave the log, or the older of two;
//! - the index is changed in its files, by a reorder of its nodes or a save:
//!   between the first file and the last, they do not go together;
//! - records of the log cannot be read, so what they named is not known.
//!
//! Whoever does one of the first three asks for the comparison before
//! ([`IndexRecheck::ask`], [`IndexRecheck::begin_save`]), and the request goes
//! once the index is saved with no write running. It is a file, so it outlives
//! the process that stopped in between.

use std::io;
use std::path::{Path, PathBuf};

use parking_lot::{Mutex, MutexGuard};

use super::atomic_write::{atomic_write, sync_parent_directory};
use super::presence::is_there;

/// The file that asks, empty, in the collection's directory.
pub(crate) const FILE: &str = "index.recheck";

/// The request to compare every row, of one collection directory.
///
/// Its `state` lock is a leaf: nothing is taken while it is held.
pub(crate) struct IndexRecheck {
    file: PathBuf,
    state: Mutex<State>,
    /// Held by an [`IndexSave`].
    saves: Mutex<()>,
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

/// A change of the index's files, asked for before it began, and the only
/// one of its collection until this is dropped. Beside another, the request
/// of the one that ends first would go while the other still writes.
#[must_use = "the index's files are changed under it"]
pub(crate) struct IndexSave<'r> {
    recheck: &'r IndexRecheck,
    request: Request,
    _alone: MutexGuard<'r, ()>,
}

impl IndexSave<'_> {
    /// Notes that the files hold what is stored for every row the log does
    /// not name ([`IndexRecheck::answered`]).
    pub(crate) fn holds_what_is_stored(&self) {
        self.recheck.answered(&self.request);
    }
}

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
        Ok(Self {
            file,
            state,
            saves: Mutex::new(()),
        })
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

    /// Waits for the change of the index's files under way, if there is one,
    /// then asks for the comparison: the caller may change them.
    ///
    /// # Errors
    ///
    /// The I/O error of writing the file: the index's must stay as they are.
    pub(crate) fn begin_save(&self) -> io::Result<IndexSave<'_>> {
        let alone = self.saves.lock();
        Ok(IndexSave {
            recheck: self,
            request: self.ask()?,
            _alone: alone,
        })
    }

    /// Whether a change of the index's files is under way.
    #[cfg(test)]
    pub(crate) fn is_saving(&self) -> bool {
        self.saves.is_locked()
    }

    /// The last request made, for an open that did what it asks.
    pub(crate) fn last(&self) -> Request {
        Request(self.state.lock().asked)
    }

    /// Withdraws `request`, the index saved holding what is stored for every
    /// row the log does not name. One made since stays, and so does a file
    /// that cannot be removed: the next open then compares for nothing.
    pub(crate) fn answered(&self, request: &Request) {
        let mut state = self.state.lock();
        if !state.there || state.asked != request.0 {
            return;
        }
        match std::fs::remove_file(&self.file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(%error, file = %self.file.display(), "not removed");
            }
            _ => state.there = false,
        }
    }
}

#[cfg(test)]
#[path = "index_recheck_tests.rs"]
mod tests;
