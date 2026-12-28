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
//! An appender of a directory holds the directory's life
//! (`index::dir_life`), as it was when the appender was made: every
//! operation on a file's tail enters it first, so an append, a cut or a
//! replacement is refused once the collection was dropped — through an
//! old appender a handle kept — and runs whole before a delete removes
//! the directory. A delete of the collection, and a create in its
//! directory, forget the directory ([`forget_dir`]): its life ends, and
//! the next writer of the directory gets new appenders, and a new life.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::dir_life::{self, Alive, Claim, DirLife, Ending, Found};
use crate::error::Result;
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
/// `dir` is canonicalized ([`dir_life::canonical`]).
pub(crate) fn appender_for(dir: &Path, kind: WalKind) -> Arc<WalAppender> {
    let dir = dir_life::canonical(dir);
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
/// files included, and ends the directory's life (`index::dir_life`): a
/// delete removes the directory's collection, a create makes a new one
/// there, and no file a fault left in it before is the new collection's.
/// The next writer of `dir` gets new appenders and a new life. A handle
/// that kept the old life writes nothing more: every write through it is
/// refused from here on with `Error::CollectionDropped`, and the writes
/// in through it end before this returns. `dir` is canonicalized as
/// [`appender_for`] does it, so any spelling of it forgets the one entry.
pub(crate) fn forget_dir(dir: &Path) {
    // Nothing is taken away, and from nobody: neither can fail.
    let _ = forget_dir_after(dir, None, || Ok(()));
}

/// [`forget_dir`] around `step`, the move that takes the directory `dir`
/// away: the life of `dir` ends first — the writes in progress in it end,
/// and the ones that come wait — then `step` runs. When it fails the life
/// goes on, the writes that waited run, and its error is returned; when
/// it succeeds the directory is forgotten, and every handle kept on it is
/// refused from then on.
///
/// `owner` stands for the database that does it, if one does: a collection of
/// another database open in the process is left to it, and `step` not run.
///
/// # Errors
///
/// [`Error::CollectionInUse`](crate::Error::CollectionInUse) in that case; the
/// error of `step`.
pub(crate) fn forget_dir_after<T>(
    dir: &Path,
    owner: Option<&Arc<()>>,
    step: impl FnOnce() -> std::io::Result<T>,
) -> Result<T> {
    // Looked at and taken in one step: a collection claimed in it after that
    // has a life of its own, which goes on.
    let lives = dir_life::registered(&dir_life::canonical(dir), owner)?;
    let ending = lives.iter().map(|life| life.end()).collect();
    let done = step()?;
    forget_ended(&lives, ending);
    Ok(done)
}

/// Ends, as [`forget_dir`] does, every life whose path leads elsewhere than
/// its directory since a link was put on the way
/// ([`dir_life::led_elsewhere`]). For the open of a database, whose
/// directory, or one it makes a collection in, may be where they lead.
pub(crate) fn forget_led_elsewhere() {
    let lives = dir_life::led_elsewhere();
    let ending = lives.iter().map(|life| life.end()).collect();
    forget_ended(&lives, ending);
}

/// Claims the directory `dir` for the collection `load` opens or makes in it
/// ([`dir_life::claim`], [`Claim::load`]), against every handle and every
/// process, for the database `owner` stands for if one does it. What the
/// process remembers of another directory that was at its
/// path, or of the collection that was there before one is made, ends as in
/// [`forget_dir`].
///
/// # Errors
///
/// [`Error::CollectionInUse`](crate::Error::CollectionInUse) when a collection
/// is open in it; the I/O error of the lock file; the error of `load`.
pub(crate) fn in_claimed_dir<T>(
    dir: &Path,
    found: Found,
    owner: Option<&Arc<()>>,
    load: impl FnOnce(Claim) -> Result<T>,
) -> Result<T> {
    let (claim, past) = dir_life::claim(dir, found, owner)?;
    let ending = past.lives.iter().map(|life| life.end()).collect();
    forget_ended(&past.lives, ending);
    drop(past);
    claim.load(load)
}

/// Forgets `lives`, which are `ending`, and their appenders.
fn forget_ended(lives: &[Arc<DirLife>], ending: Vec<Ending>) {
    // In one step for [`appender_for`]: no new appender takes an ended life.
    let mut registry = REGISTRY.lock();
    let locks = dir_life::forget(lives);
    registry.retain(|_, appender| !lives.iter().any(|ended| appender.is_of(ended)));
    drop(registry);
    ending.into_iter().for_each(Ending::confirm);
    drop(locks);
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
    /// The life of the directory the files are in, for an appender of
    /// [`appender_for`]: ended when the directory was forgotten
    /// ([`forget_dir`]).
    life: Option<Arc<DirLife>>,
}

impl WalAppender {
    /// An appender whose files have nothing to settle, and are in no
    /// collection's directory.
    pub(crate) const fn new() -> Self {
        Self {
            tail: Mutex::new(Tail {
                unsettled: BTreeMap::new(),
                dir: None,
            }),
            life: None,
        }
    }

    fn is_of(&self, life: &Arc<DirLife>) -> bool {
        self.life.as_ref().is_some_and(|own| Arc::ptr_eq(own, life))
    }

    /// The appender of the WALs in the canonical directory `dir`, on the
    /// directory's life.
    fn in_dir(dir: PathBuf) -> Self {
        let life = dir_life::life_for(&dir);
        Self {
            tail: Mutex::new(Tail {
                unsettled: BTreeMap::new(),
                dir: Some(dir),
            }),
            life: Some(life),
        }
    }

    /// Whether no file of this appender has anything to settle. Asked by
    /// [`appender_for`] only of an appender nothing but the registry holds,
    /// so its lock is free.
    fn is_settled(&self) -> bool {
        self.tail.lock().unsettled.is_empty()
    }

    /// Takes the append lock: the only way to append to a file this
    /// appender covers, to cut it, or to empty it. It enters the directory
    /// first and leaves it last, whoever the caller is: a delete waits for
    /// the writes in, and one of them may wait for this lock. A caller of a
    /// dropped collection gets the lock too, and is refused by
    /// [`WalTail::alive`].
    #[track_caller]
    pub(crate) fn lock(&self) -> WalTail<'_> {
        let life = self.life.as_deref();
        let entered = life.and_then(|life| life.enter().ok());
        #[cfg(test)]
        if let Some(tail) = self.tail.try_lock() {
            return WalTail {
                tail,
                life,
                _entered: entered,
            };
        }
        #[cfg(test)]
        super::wal_framing::fault::contended();
        WalTail {
            tail: self.tail.lock(),
            life,
            _entered: entered,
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
    /// The appender's [`WalAppender::life`].
    life: Option<&'a DirLife>,
    /// The directory, entered before `tail` was locked. Fields are dropped
    /// in this order: it is left after the lock is released.
    _entered: Option<Alive<'a>>,
}

impl<'a> WalTail<'a> {
    /// Enters the directory of the appender's files for an operation on a
    /// file's tail (`index::dir_life`): the operation runs whole while what
    /// this returns is held, and is refused once the collection the
    /// appender was made for was dropped — deleted, or another created in
    /// its directory — since the file is not that collection's any more.
    /// An appender of no directory enters nothing.
    ///
    /// # Errors
    ///
    /// Returns `Error::CollectionDropped` naming the collection, once
    /// dropped.
    pub(crate) fn alive(&self) -> Result<Option<Alive<'a>>> {
        self.life.map(DirLife::enter).transpose()
    }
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
