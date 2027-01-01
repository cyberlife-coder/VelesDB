//! Who has a collection directory open: one [`Claim`] at a time, whatever
//! path leads to the directory and whichever process asks.
//!
//! A handle writes the files of its collection from the offsets and the maps
//! it keeps of them. A second one opened on the directory would write from
//! its own, over the first one's. So a collection is assembled under a claim
//! its clones share, taken before anything in the directory is read: in this
//! process the directory's entry in `LIVES` says it is claimed, and a lock on
//! the file `collection.lock` in it tells the others.
//!
//! The claim goes with the last clone. A database, which has the data
//! directory to itself, takes one over from a handle kept: it ends the life
//! of the directory first (`wal_appender::forget_dir`), and the claim with it.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Instant;

use super::{canonical, identity, DirLife, Known, LIVES};
use crate::error::{Error, Result};
use crate::storage::dir_lock::{self, STARTING};
use crate::storage::presence::is_there;

/// The file a claim locks. It stays in the directory: one removed could be
/// locked by one process while another locks the next.
pub(super) const LOCK_FILE: &str = "collection.lock";

/// The directories another process has, or that a database is about to open
/// ([`ask_for`]), each with since when it is asked for. A copy of the lock about
/// to be closed is gone [`STARTING`] later: only the first who ask wait for it.
static HELD: parking_lot::Mutex<BTreeMap<PathBuf, Instant>> =
    parking_lot::Mutex::new(BTreeMap::new());

/// Asks for `dirs`, to be opened one after the other: one wait serves them all.
pub(crate) fn ask_for(dirs: impl IntoIterator<Item = PathBuf>) {
    let dirs: Vec<_> = dirs.into_iter().map(|dir| canonical(&dir)).collect();
    let now = Instant::now();
    let mut held = HELD.lock();
    for dir in dirs {
        held.entry(dir).or_insert(now);
    }
    drop(held);
}

/// What a claim is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// The collection that is in the directory.
    Collection,
    /// One to be made there: what was known of the directory is not of it.
    Nothing,
}

/// A directory claimed: the collection opened in it holds this, and no other
/// is opened there until it is dropped or the life of the directory ends.
#[must_use = "the directory is given back when this is dropped"]
#[derive(Debug)]
pub(crate) struct Claim {
    dir: PathBuf,
    life: Arc<DirLife>,
}

/// The lives a claim found that are not its directory's any more. The caller
/// ends them, then drops this: another process may have their directories.
#[must_use = "a handle that has one of these lives goes on until it is ended"]
#[derive(Debug)]
pub(crate) struct Past {
    pub(crate) lives: Vec<Arc<DirLife>>,
    _locks: Vec<File>,
}

impl Claim {
    /// Runs `load`, which opens or makes a collection in the directory, the
    /// other processes kept out. The directory is entered until it returns: a
    /// database that takes it over waits for the collection to be whole, and
    /// so does an open of another directory put in its place.
    ///
    /// `load` opens its stores by their paths. If the directory is not at its
    /// path any more once it returns, some may be in the other one, and on its
    /// life: what it opened is dropped here, before anyone else goes on.
    ///
    /// # Errors
    ///
    /// [`Error::CollectionInUse`] when another process has a collection open in
    /// it, a database took it over first, or it was moved meanwhile; the I/O
    /// error of the lock file; the error of `load`.
    pub(crate) fn load<T>(self, load: impl FnOnce(Self) -> Result<T>) -> Result<T> {
        let (dir, life) = (self.dir.clone(), Arc::clone(&self.life));
        let _entered = life.enter().map_err(|_| in_use(&dir))?;
        self.lock()?;
        let loaded = load(self)?;
        if !is_in_place(&dir, &life) {
            drop(loaded);
            return Err(in_use(&dir));
        }
        Ok(loaded)
    }

    /// Keeps the other processes out of the directory, for as long as this is
    /// held.
    fn lock(&self) -> Result<()> {
        let asked = Instant::now();
        let since = HELD.lock().get(&self.dir).copied();
        let wait = since.map_or(STARTING, |since| STARTING.saturating_sub(since.elapsed()));
        let Some(file) = dir_lock::acquire(&self.dir.join(LOCK_FILE), wait)? else {
            let mut held = HELD.lock();
            held.retain(|dir, _| is_there(dir).unwrap_or(true));
            held.entry(self.dir.clone()).or_insert(asked);
            drop(held);
            return Err(in_use(&self.dir));
        };
        HELD.lock().remove(&self.dir);
        self.known(|known| known.lock = Some(file));
        Ok(())
    }

    /// Runs `on` with the directory's entry, `None` once its life ended.
    fn known<T>(&self, on: impl FnOnce(&mut Known) -> T) -> Option<T> {
        let mut lives = LIVES.lock();
        let own = lives
            .get_mut(&self.dir)
            .filter(|known| Arc::ptr_eq(&known.life, &self.life));
        let done = own.map(on);
        drop(lives);
        done
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        // The lock is dropped with no life locked.
        drop(self.known(|known| {
            known.claimed = false;
            known.lock.take()
        }));
    }
}

/// Whether the directory `life` is the life of is still the one at `dir`.
fn is_in_place(dir: &Path, life: &Arc<DirLife>) -> bool {
    let id = identity(dir);
    let led_here = canonical(dir) == dir;
    let lives = LIVES.lock();
    let known = lives.get(dir);
    let own = known.is_some_and(|known| Arc::ptr_eq(&known.life, life) && known.id == id);
    drop(lives);
    led_here && own
}

/// The lives registered for the canonical directory `dir`, of those something
/// holds: the one of its path, and the one it had under another name if it was
/// renamed since. They are for the caller to end, whom `owner` stands for when
/// it is a database.
///
/// # Errors
///
/// [`Error::CollectionInUse`] when a collection of another open database of
/// this process is in it, open or being opened: a link in the data directory
/// of `owner` leads there.
pub(crate) fn registered(dir: &Path, owner: Option<&Arc<()>>) -> Result<Vec<Arc<DirLife>>> {
    let id = identity(dir);
    let theirs = |known: &Known| {
        let of_it = known.owner.upgrade().filter(|_| known.claimed);
        of_it.is_some_and(|of_it| owner.is_some_and(|owner| !Arc::ptr_eq(&of_it, owner)))
    };
    let lives = LIVES.lock();
    let mut entries = lives.iter();
    if entries.any(|(path, known)| theirs(known) && known.is_of(path, dir, id)) {
        drop(lives);
        return Err(in_use(dir));
    }
    let of_dir = lives
        .iter()
        .filter(|(path, known)| *path == dir || id.is_some() && known.id == id)
        .map(|(_, known)| Arc::clone(&known.life))
        .collect();
    drop(lives);
    Ok(of_dir)
}

/// Claims the directory `dir`, which is there, against the handles of this
/// process, for the database `owner` stands for if one opens the collection;
/// [`Claim::load`] keeps the other processes out. The lives in what is
/// returned with it are that of another directory that was at this path, and,
/// for a collection to be made, the ones the directory had.
///
/// # Errors
///
/// [`Error::CollectionInUse`] when a collection is open in it.
pub(crate) fn claim(dir: &Path, found: Found, owner: Option<&Arc<()>>) -> Result<(Claim, Past)> {
    let dir = canonical(dir);
    let id = identity(&dir);
    let is_dir = |path: &Path, known: &Known| known.is_of(path, &dir, id);
    let mut lives = LIVES.lock();
    if lives
        .iter()
        .any(|(path, known)| known.claimed && is_dir(path, known))
    {
        drop(lives);
        return Err(in_use(&dir));
    }
    let is_past = |path: &Path, known: &Known| {
        if is_dir(path, known) {
            found == Found::Nothing
        } else {
            path == dir
        }
    };
    let past: Vec<PathBuf> = lives
        .iter()
        .filter(|(path, known)| is_past(path, known))
        .map(|(path, _)| path.clone())
        .collect();
    let past: Vec<Known> = past.iter().filter_map(|path| lives.remove(path)).collect();
    let known = lives
        .entry(dir.clone())
        .or_insert_with_key(|dir| Known::new(dir));
    known.claimed = true;
    known.owner = owner.map_or_else(Weak::new, Arc::downgrade);
    let life = Arc::clone(&known.life);
    drop(lives);
    let (lives, locks): (Vec<_>, Vec<_>) = past
        .into_iter()
        .map(|known| (known.life, known.lock))
        .unzip();
    let past = Past {
        lives,
        _locks: locks.into_iter().flatten().collect(),
    };
    Ok((Claim { dir, life }, past))
}

fn in_use(dir: &Path) -> Error {
    Error::CollectionInUse(dir.display().to_string())
}

#[cfg(test)]
#[path = "claim_tests.rs"]
mod tests;
