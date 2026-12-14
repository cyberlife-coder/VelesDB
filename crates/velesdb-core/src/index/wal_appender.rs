//! The append lock of a WAL, and what it remembers of the file's tail.
//!
//! Every append to a length-prefixed WAL of this crate — the graph edge
//! WAL, the BM25 WAL, a sparse index WAL — goes through
//! `WalTail::append` (`index/wal_framing.rs`), a method of the guard of
//! this lock. That is what makes an append that fails leave the file as it
//! was: the length it started from is read, and the file cut back to it,
//! with no other append to the file in between.
//!
//! A [`WalAppender`] is shared by every writer of the files it covers: one
//! per collection for its `edges.wal`, one per collection for its
//! `bm25.wal`, one per collection for the WALs of its sparse indexes, and
//! one for the process behind the sparse persistence functions that take
//! only a path (`index::sparse::persistence`).
//!
//! The lock also carries, per file, what a fault left unsettled
//! ([`Unsettled`]): a tail that could not be cut back, a directory entry
//! that could not be synced. A file with such a history refuses appends
//! until it is settled (`WalTail::restore`). The memory is the process's:
//! a file reopened after a restart is settled by the open's replay, which
//! cuts what it cannot read.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::lock_audit::{Mutex, MutexGuard};

/// What a fault left to settle in one WAL file before it takes an append.
#[derive(Debug, Default)]
pub(super) struct Unsettled {
    /// The length the file's acknowledged entries end at, when bytes of an
    /// append that was not acknowledged may sit behind them.
    pub(super) cut_to: Option<u64>,
    /// The file's name may not be in its directory on disk.
    pub(super) directory_unsynced: bool,
}

/// What the lock guards: the unsettled files, by path.
#[derive(Debug, Default)]
pub(super) struct Tail {
    pub(super) unsettled: BTreeMap<PathBuf, Unsettled>,
}

/// The append lock of one or several WAL files. See the module
/// documentation.
#[derive(Debug)]
pub(crate) struct WalAppender {
    tail: Mutex<Tail>,
}

impl WalAppender {
    /// An appender whose files have nothing to settle.
    pub(crate) const fn new() -> Self {
        Self {
            tail: Mutex::new(Tail {
                unsettled: BTreeMap::new(),
            }),
        }
    }

    /// Takes the append lock: the only way to append to a file this
    /// appender covers, to cut it, or to empty it.
    #[track_caller]
    pub(crate) fn lock(&self) -> WalTail<'_> {
        #[cfg(test)]
        if let Some(tail) = self.tail.try_lock() {
            return WalTail { tail };
        }
        #[cfg(test)]
        super::wal_framing::fault::contended();
        WalTail {
            tail: self.tail.lock(),
        }
    }
}

impl Default for WalAppender {
    fn default() -> Self {
        Self::new()
    }
}

/// The append lock of a WAL, held. Its methods are the operations on the
/// file's tail (`index/wal_framing.rs`).
#[must_use = "the append lock is released when the guard is dropped"]
pub(crate) struct WalTail<'a> {
    pub(super) tail: MutexGuard<'a, Tail>,
}

#[cfg(test)]
impl WalTail<'_> {
    /// Whether the file at `wal_path` refuses appends until it is settled.
    pub(crate) fn is_unsettled(&self, wal_path: &std::path::Path) -> bool {
        self.tail.unsettled.contains_key(wal_path)
    }
}
