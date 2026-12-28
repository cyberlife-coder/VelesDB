//! Whether a collection directory is still the collection's: one gate per
//! directory, held by every write for as long as it writes.
//!
//! A collection handle — a `Collection` and every wrapper and binding
//! object that holds one — outlives a delete of its collection: the
//! caller keeps it. Its files are then not the collection's any more: the
//! directory is removed, and a create of the same name may make a new
//! collection there. A write through the kept handle must not reach it.
//!
//! The gate is the one owner of that question. Each canonical directory
//! has one [`DirLife`] for the process ([`life_for`]): every handle opened
//! on the collection, and every WAL appender of its directory
//! (`index::wal_appender`), holds the one of the directory as it was when
//! they were opened. A write enters it ([`DirLife::enter`]) before it
//! touches the directory — a file it opens or creates by path, a store it
//! writes through, a WAL it appends to — and holds what it gets,
//! [`Alive`], until it ends: the check and the write are one critical
//! section. A delete ends the life ([`DirLife::end`]): it waits until no
//! write is in, keeps new ones out while it removes the directory, and
//! then marks the life dead ([`Ending::confirm`]) and forgets it
//! ([`forget`]): every write through a handle that held it is refused
//! from then on with [`Error::CollectionDropped`](crate::Error::CollectionDropped), and the next open of
//! the directory gets a new life. A delete that fails gives the life back
//! alive ([`Ending`] dropped unconfirmed): the collection takes writes as
//! before.
//!
//! A store kept with its handle still has a file open when the life ended,
//! and maybe bytes to write to it or to cut off it. It asks the life before
//! it does ([`DirLife::enter_to_close`]): the file is another store's.
//!
//! # Lock order
//!
//! The gate comes before every lock of the collection: a write enters it
//! first, and takes its locks inside. Entering is reentrant for a thread
//! that is already in — a write that calls another write method enters
//! again without waiting — so the gate cannot deadlock against itself.
//! While a delete waits for the writes in, or removes the directory, a
//! thread that is not in yet waits at the gate, holding no lock of the
//! collection: the writes that are in finish, and the delete goes on.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use crate::storage::atomic_write::parent_directory;

mod claim;
mod gate;
#[cfg(all(test, loom))]
mod gate_loom_tests;

pub(crate) use claim::{check_free_of_others, claim, Claim, Found};
pub(crate) use gate::{Alive, DirLife, Ending};

/// What the gate waits with, and tells its threads apart by.
mod sync {
    pub(super) use parking_lot::{Condvar, Mutex};
    pub(super) use std::thread::{current, ThreadId};
}

/// A directory's life, and who has it open.
struct Known {
    life: Arc<DirLife>,
    /// What tells the directory once it was renamed ([`identity`]).
    id: Option<(u64, u64)>,
    /// Whether a collection is open in it ([`claim()`]).
    claimed: bool,
    /// The lock of the one that is, against other processes.
    lock: Option<File>,
    /// The database it is of, while that one is open.
    owner: Weak<()>,
}

impl Known {
    /// The directory `dir`, open to nobody yet.
    fn new(dir: &Path) -> Self {
        Self {
            life: Arc::new(DirLife::new(name_of(dir))),
            id: identity(dir),
            claimed: false,
            lock: None,
            owner: Weak::new(),
        }
    }

    /// Whether `dir`, whose identity is `id`, is the directory this is the
    /// entry of, filed under `path`.
    fn is_of(&self, path: &Path, dir: &Path, id: Option<(u64, u64)>) -> bool {
        self.id == id && (id.is_some() || path == dir) && self.is_locked_in(dir)
    }

    /// Whether the file this has locked, if any, is the one in `dir`. The
    /// identity of a directory that was removed is given to the next one made;
    /// that of a file held open is not.
    fn is_locked_in(&self, dir: &Path) -> bool {
        #[cfg(unix)]
        if let Some(lock) = &self.lock {
            use std::os::unix::fs::MetadataExt;
            let own = lock.metadata().map(|file| (file.dev(), file.ino())).ok();
            return own.is_some() && own == identity(&dir.join(claim::LOCK_FILE));
        }
        #[cfg(not(unix))]
        let _ = dir;
        true
    }
}

/// The life of every canonical directory in use. An entry goes once
/// nothing holds its life but this map ([`life_for`]), or its directory is
/// forgotten ([`forget`]).
static LIVES: parking_lot::Mutex<BTreeMap<PathBuf, Known>> =
    parking_lot::Mutex::new(BTreeMap::new());

/// What tells the directory or file `dir` from every other whatever it is
/// called: its device and its inode. `None` when it is not there, and on a system
/// that has none to give; Windows renames no directory with a file open.
fn identity(dir: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let found = std::fs::metadata(dir).ok()?;
        Some((found.dev(), found.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// `dir`, canonicalized. One that is not there is given the path it will
/// have, or, its parent not there either, is left as it is.
#[must_use]
pub(crate) fn canonical(dir: &Path) -> PathBuf {
    let to_come = || {
        let parent = std::fs::canonicalize(parent_directory(dir)).ok()?;
        Some(parent.join(dir.file_name()?))
    };
    std::fs::canonicalize(dir)
        .ok()
        .or_else(to_come)
        .unwrap_or_else(|| dir.to_path_buf())
}

/// The path the files of `dir` are made by, always absolute: `dir`
/// canonicalized, or, where the system does not resolve it — it is not
/// there, it is below a directory the process may not search, some virtual
/// drives of Windows —, from the current directory.
///
/// # Errors
///
/// That there is no current directory, for a relative path.
pub(crate) fn resolved(dir: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(&dir).or_else(|_| std::path::absolute(&dir))
}

/// Makes the directory `dir` where there is none; the path its files are
/// made by ([`resolved`]).
///
/// # Errors
///
/// The I/O error of the directory's creation, or that of [`resolved`].
pub(crate) fn made(dir: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(&dir)?;
    resolved(dir)
}

/// The life of the collection directory `dir`: the one every handle and
/// WAL appender opened on it holds, made alive for the directory's first
/// writer, or its first after it was forgotten.
#[must_use]
pub(crate) fn life_for(dir: &Path) -> Arc<DirLife> {
    let dir = canonical(dir);
    let mut lives = LIVES.lock();
    lives.retain(|_, known| Arc::strong_count(&known.life) > 1);
    let known = lives.entry(dir).or_insert_with_key(|dir| Known::new(dir));
    let life = Arc::clone(&known.life);
    drop(lives);
    life
}

/// The lives registered for the canonical directory `dir`, of those
/// something holds: the one of its path, and the one it had under another
/// name if it was renamed since.
#[must_use]
pub(crate) fn registered(dir: &Path) -> Vec<Arc<DirLife>> {
    let id = identity(dir);
    let lives = LIVES.lock();
    let of_dir = lives
        .iter()
        .filter(|(path, known)| *path == dir || id.is_some() && known.id == id)
        .map(|(_, known)| Arc::clone(&known.life))
        .collect();
    drop(lives);
    of_dir
}

/// The lives, of those something holds, whose path leads now to another
/// directory than theirs, or, their parent being another, to one still to
/// come there: a link was put on the way since. What a handle that holds one
/// opens or creates by its path is another's. A path that is itself a link to
/// nothing is not one: the directory may be on its way there.
#[must_use]
pub(crate) fn led_elsewhere() -> Vec<Arc<DirLife>> {
    let elsewhere = |path: &Path, id| identity(path) != id && canonical(path) != *path;
    let lives = LIVES.lock();
    let known: Vec<_> = lives
        .iter()
        .map(|(path, known)| (path.clone(), known.id, Arc::clone(&known.life)))
        .collect();
    drop(lives);
    known
        .into_iter()
        .filter(|(path, id, _)| elsewhere(path, *id))
        .map(|(_, _, life)| life)
        .collect()
}

/// Forgets `ended`, lives [`registered`] or [`led_elsewhere`] gave: the next
/// writer of their directory gets a new one. They are ended by the caller
/// ([`DirLife::end`]), who drops the locks this returns once they are: until
/// then a store is still closed in the directory.
#[must_use = "another process has the directory once its lock is dropped"]
pub(crate) fn forget(ended: &[Arc<DirLife>]) -> Vec<File> {
    let mut locks = Vec::new();
    LIVES.lock().retain(|_, known| {
        let kept = !ended.iter().any(|ended| Arc::ptr_eq(ended, &known.life));
        if !kept {
            locks.extend(known.lock.take());
        }
        kept
    });
    locks
}

/// The name a refusal gives a collection: its directory's.
fn name_of(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
#[path = "dir_life_tests.rs"]
mod tests;
