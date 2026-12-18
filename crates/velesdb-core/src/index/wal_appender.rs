//! The append lock of a WAL, and what it remembers of the file's tail.
//!
//! Every append to a length-prefixed WAL of this crate — the graph edge
//! WAL, the BM25 WAL, a sparse index WAL — goes through
//! `WalTail::append` (`index/wal_framing.rs`), a method of the guard of
//! this lock. That is what makes an append that fails leave the file as it
//! was: the length it started from is read, and the file cut back to it,
//! with no other append to the file in between.
//!
//! A [`WalAppender`] is shared by every writer of the files it covers, and
//! there is one per directory and kind of WAL for the process
//! ([`appender_for`]): the `edges.wal` of a directory, its `bm25.wal`, and
//! the WALs of its sparse indexes. A collection at runtime, its open, and
//! the sparse persistence functions that take only a path
//! (`index::sparse::persistence`) all take that one, whatever they call
//! the directory: it is keyed by its canonical path.
//!
//! The lock also carries, per file, what a fault left unsettled
//! ([`Unsettled`]): a tail that could not be cut back, a directory entry
//! that could not be synced. A file with such a history refuses appends
//! until it is settled (`WalTail::restore`). The memory is the process's:
//! a file reopened after a restart is settled by the open's replay, which
//! cuts what it cannot read.
//!
//! An appender is also the identity of the collection it was opened for.
//! A delete of the collection, and a create in its directory, forget the
//! directory's appenders ([`forget_dir`]): the next writer of the
//! directory gets new ones, and a handle that kept one of the old — a
//! `Collection` held across a delete and a create of the same name —
//! writes nothing more to the files it covered, which are the new
//! collection's now. Every write it tries is refused, naming why
//! ([`WalTail::refuse_if_dropped`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::lock_audit::{Mutex, MutexGuard};

/// Which WALs of a directory an appender covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum WalKind {
    /// A collection's `edges.wal`.
    Edge,
    /// A collection's `bm25.wal`.
    Bm25,
    /// The WALs of the sparse indexes of a directory, every name's.
    Sparse,
}

/// The appender of every `(directory, kind)` in use, by the directory's
/// canonical path. An entry goes once nothing holds its appender but this
/// map and its files have nothing to settle; one with something to settle
/// stays, so a writer that comes after the one a fault failed still finds
/// the file refusing appends.
static REGISTRY: parking_lot::Mutex<BTreeMap<(PathBuf, WalKind), Arc<WalAppender>>> =
    parking_lot::Mutex::new(BTreeMap::new());

/// The append lock of the `kind` WALs in `dir`: the one every writer of
/// those files takes — a collection at runtime and at its open, and the
/// sparse persistence functions that take only a path — so what a fault
/// left unsettled in a file is seen by all of them (module documentation).
/// `dir` is canonicalized; one that cannot be (it is not there yet) is
/// keyed as given.
pub(crate) fn appender_for(dir: &Path, kind: WalKind) -> Arc<WalAppender> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut registry = REGISTRY.lock();
    registry.retain(|_, appender| Arc::strong_count(appender) > 1 || !appender.is_settled());
    let appender = Arc::clone(
        registry
            .entry((dir.clone(), kind))
            .or_insert_with(|| Arc::new(WalAppender::in_dir(dir))),
    );
    drop(registry);
    appender
}

/// Forgets what the process remembers of the WALs in `dir`, unsettled
/// files included: a delete removes the directory's collection, a create
/// makes a new one there, and no file a fault left in it before is the
/// new collection's. The next writer of `dir` gets new appenders. An old
/// one a handle still holds is dropped: every write through it is refused
/// from here on ([`WalTail::refuse_if_dropped`]), and a write in progress
/// through it ends before this returns. `dir` is canonicalized as
/// [`appender_for`] does it, so any spelling of it forgets the one entry.
pub(crate) fn forget_dir(dir: &Path) {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut forgotten = Vec::new();
    REGISTRY.lock().retain(|(held, _), appender| {
        let keep = *held != dir;
        if !keep {
            forgotten.push(Arc::clone(appender));
        }
        keep
    });
    for appender in forgotten {
        appender.dropped.store(true, Ordering::Release);
        // Taken and released, with no other lock held: a write that
        // passed its check before the flag was set has ended.
        drop(appender.tail.lock());
    }
}

/// The number of appenders registered for the canonical directory `dir`.
#[cfg(test)]
pub(crate) fn registered(dir: &Path) -> usize {
    REGISTRY
        .lock()
        .keys()
        .filter(|(held, _)| held == dir)
        .count()
}

/// What a fault left to settle in one WAL file before it takes an append.
#[derive(Debug, Default)]
pub(super) struct Unsettled {
    /// The length the file's acknowledged entries end at, when bytes of an
    /// append that was not acknowledged may sit behind them.
    pub(super) cut_to: Option<u64>,
    /// The file's name may not be in its directory on disk.
    pub(super) directory_unsynced: bool,
}

/// What the lock guards: the unsettled files, by path ([`Tail::key`]).
#[derive(Debug, Default)]
pub(super) struct Tail {
    pub(super) unsettled: BTreeMap<PathBuf, Unsettled>,
    /// The canonical directory of an appender of [`appender_for`]: its
    /// files are all in it.
    dir: Option<PathBuf>,
}

impl Tail {
    /// The key of the file at `wal_path` in [`Self::unsettled`]: its name in
    /// the appender's canonical directory, so that two spellings of one
    /// file's path are one file; the path as given for an appender that is
    /// not of one directory.
    pub(super) fn key(&self, wal_path: &Path) -> PathBuf {
        match (&self.dir, wal_path.file_name()) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => wal_path.to_path_buf(),
        }
    }
}

/// The append lock of one or several WAL files. See the module
/// documentation.
#[derive(Debug)]
pub(crate) struct WalAppender {
    tail: Mutex<Tail>,
    /// Set once the directory was forgotten ([`forget_dir`]): its
    /// collection was deleted, or another created there.
    dropped: AtomicBool,
}

impl WalAppender {
    /// An appender whose files have nothing to settle.
    pub(crate) const fn new() -> Self {
        Self {
            tail: Mutex::new(Tail {
                unsettled: BTreeMap::new(),
                dir: None,
            }),
            dropped: AtomicBool::new(false),
        }
    }

    /// The appender of the WALs in the canonical directory `dir`.
    const fn in_dir(dir: PathBuf) -> Self {
        Self {
            tail: Mutex::new(Tail {
                unsettled: BTreeMap::new(),
                dir: Some(dir),
            }),
            dropped: AtomicBool::new(false),
        }
    }

    /// [`WalTail::refuse_if_dropped`] without the lock: for a writer of
    /// the collection directory `dir` that writes no file of this
    /// appender's, and writes nothing once the collection was dropped.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CollectionDropped`] naming the collection, once
    /// dropped.
    pub(crate) fn refuse_if_dropped(&self, dir: &Path) -> Result<()> {
        refuse_if(&self.dropped, dir)
    }

    /// Whether no file of this appender has anything to settle. Asked by
    /// [`appender_for`] only of an appender nothing but the registry holds,
    /// so its lock is free.
    fn is_settled(&self) -> bool {
        self.tail.lock().unsettled.is_empty()
    }

    /// Takes the append lock: the only way to append to a file this
    /// appender covers, to cut it, or to empty it.
    #[track_caller]
    pub(crate) fn lock(&self) -> WalTail<'_> {
        #[cfg(test)]
        if let Some(tail) = self.tail.try_lock() {
            return WalTail {
                tail,
                dropped: &self.dropped,
            };
        }
        #[cfg(test)]
        super::wal_framing::fault::contended();
        WalTail {
            tail: self.tail.lock(),
            dropped: &self.dropped,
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
    /// The appender's [`WalAppender::dropped`].
    dropped: &'a AtomicBool,
}

impl WalTail<'_> {
    /// Refuses a write to the file at `wal_path` through an appender whose
    /// directory was forgotten ([`forget_dir`]): the collection it was
    /// opened for was deleted, or another was created in its directory,
    /// and the file is not that collection's any more.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CollectionDropped`] naming the collection of the
    /// file's directory, once dropped.
    pub(crate) fn refuse_if_dropped(&self, wal_path: &Path) -> Result<()> {
        refuse_if(self.dropped, wal_path.parent().unwrap_or(wal_path))
    }
}

/// The refusal of a write to the collection directory `dir` through an
/// appender `dropped` says was forgotten ([`WalTail::refuse_if_dropped`]):
/// [`Error::CollectionDropped`], naming the collection by its directory.
fn refuse_if(dropped: &AtomicBool, dir: &Path) -> Result<()> {
    if !dropped.load(Ordering::Acquire) {
        return Ok(());
    }
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    Err(Error::CollectionDropped(name))
}

#[cfg(test)]
impl WalTail<'_> {
    /// Whether the file at `wal_path` refuses appends until it is settled.
    pub(crate) fn is_unsettled(&self, wal_path: &std::path::Path) -> bool {
        self.tail.unsettled.contains_key(&self.tail.key(wal_path))
    }
}

#[cfg(test)]
#[path = "wal_appender_tests.rs"]
mod wal_appender_tests;
