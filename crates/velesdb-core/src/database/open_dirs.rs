//! Which collection directory is open, under which name.
//!
//! A collection is its directory, and two names can lead to one: a link
//! beside the directory, a second spelling of the name on a file system
//! that folds case. Each name has its own lock (`name_locks`), so the
//! locks do not keep one directory from being opened twice — two handles
//! over one set of files, each appending to the same WALs from its own
//! offsets. A directory is therefore claimed, by its identity, for the
//! name that opens it, and a getter of another name that leads to it is
//! refused. Only its first name can claim it (`Database::first_name`):
//! claimed by whichever is asked for first, a link would take a collection
//! from its own name, and its delete remove it.
//!
//! The same identity keys what is remembered of a directory whose open
//! failed: why, for a create of its name to say (`registration`).
//!
//! # One lock for the look and the claim
//!
//! A directory is looked at — made, for a create — and claimed under the
//! `by_dir` lock, in one step; a create renames it onto its name under
//! the same lock (`move_claimed`). Looked at first and claimed after, a
//! getter of a name that leads nowhere yet and a create that makes the
//! directory in between would both end up holding it: the getter's claim,
//! made on the identity it read before the create's, would replace the
//! create's or be dropped over it.
//!
//! # Identity is read once
//!
//! On Unix the identity is the device and inode of what the path leads
//! to. It is read when the directory is claimed and not again: a
//! directory removed behind the database's back and another made that
//! the file system gives the same inode is, to this module, the first.
//! `make_and_claim` settles the case it can see — a new directory is
//! nobody's yet — and a delete gives back what its name held. Elsewhere
//! the identity is the canonical path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::Error;

/// How many refusals are remembered as logged before the memory is
/// emptied: a bound, not a cache — past it a refusal is logged once more.
const REFUSALS_KEPT: usize = 64;

/// What tells one directory from another, whatever path led to it.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct DirId((u64, u64));

#[cfg(not(unix))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct DirId(PathBuf);

/// The identity of the directory `dir` leads to.
#[cfg(unix)]
pub(super) fn dir_id(dir: &Path) -> std::io::Result<DirId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(dir)?;
    Ok(DirId((meta.dev(), meta.ino())))
}

#[cfg(not(unix))]
pub(super) fn dir_id(dir: &Path) -> std::io::Result<DirId> {
    std::fs::canonicalize(dir).map(DirId)
}

/// Why the collection in a directory could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Unopened {
    /// Another process has it open, or another database of this one.
    InUse,
    /// It cannot be read, for this reason.
    Damaged(String),
}

impl From<&Error> for Unopened {
    fn from(error: &Error) -> Self {
        match error {
            Error::CollectionInUse(_) => Self::InUse,
            error => Self::Damaged(error.to_string()),
        }
    }
}

/// A directory whose open failed: where it was found, and why it failed.
#[derive(Debug)]
struct Failed {
    dir: PathBuf,
    why: Unopened,
}

/// The directories open, each under the name that claimed it, the
/// directories whose open failed, and the refusals logged.
#[derive(Debug, Default)]
pub(super) struct OpenDirs {
    by_dir: parking_lot::Mutex<HashMap<DirId, String>>,
    failed: parking_lot::Mutex<HashMap<DirId, Failed>>,
    /// The holder each refused name was last logged with.
    refused: parking_lot::Mutex<HashMap<String, String>>,
}

/// A directory claimed for a name. Dropped, it gives the directory back;
/// [`kept`](Self::keep), the directory stays claimed until the name is
/// [released](OpenDirs::release).
#[derive(Debug)]
pub(super) struct DirClaim<'a> {
    dirs: &'a OpenDirs,
    id: DirId,
    name: String,
    /// `false` once kept, and for a directory the name held already.
    given_back_on_drop: bool,
}

/// A directory whose last open failed ([`OpenDirs::failure`]).
#[derive(Debug)]
pub(super) struct Remembered<'a> {
    dirs: &'a OpenDirs,
    id: DirId,
}

/// What a look at a directory to claim found.
enum Look<'a> {
    Claimed(DirClaim<'a>),
    /// Another name, this one, holds it.
    Held(String),
    /// Nobody holds it, and its first name was not asked.
    Free(DirId),
}

impl OpenDirs {
    /// Claims `dir` for `name`: `Ok(Err(other))` when another name holds it,
    /// or when `first_name` gives another for a directory nobody holds; an
    /// I/O error when the directory cannot be looked at — `NotFound`
    /// when it is not there. A directory `name` holds already is claimed
    /// again, and stays held whatever becomes of the claim.
    ///
    /// `first_name` is asked with the claims unlocked: it looks at the whole
    /// data directory, whose links may lead to a slow disk, and the other names
    /// would wait. The directory is then looked at again: another name may have
    /// claimed it meanwhile, or another directory be in its place, whose first
    /// name is asked in turn.
    pub(super) fn claim<'a>(
        &'a self,
        name: &str,
        dir: &Path,
        first_name: impl Fn(&DirId) -> std::io::Result<Option<String>>,
    ) -> std::io::Result<Result<DirClaim<'a>, String>> {
        let mut asked = None;
        loop {
            match self.look(name, dir, asked.as_ref())? {
                Look::Claimed(claim) => return Ok(Ok(claim)),
                Look::Held(holder) => return Ok(Err(holder)),
                Look::Free(id) => {
                    if let Some(first) = first_name(&id)? {
                        return Ok(Err(first));
                    }
                    asked = Some(id);
                }
            }
        }
    }

    /// Looks at `dir` and claims it for `name` in one step under the lock of
    /// the claims (module documentation), a directory nobody holds only when it
    /// is `asked`, the one `name` is known to be the first name of.
    fn look(&self, name: &str, dir: &Path, asked: Option<&DirId>) -> std::io::Result<Look<'_>> {
        let mut by_dir = self.by_dir.lock();
        let id = dir_id(dir)?;
        let given_back_on_drop = match by_dir.get(&id) {
            Some(holder) if holder != name => return Ok(Look::Held(holder.clone())),
            Some(_) => false,
            None if asked == Some(&id) => {
                by_dir.insert(id.clone(), name.to_string());
                true
            }
            None => return Ok(Look::Free(id)),
        };
        drop(by_dir);
        Ok(Look::Claimed(self.claimed(id, name, given_back_on_drop)))
    }

    /// Makes the directory `dir` and claims it for `name`, in one step
    /// under the lock of the claims: a getter of another name that leads
    /// to `dir` finds no directory, or one claimed for `name`.
    ///
    /// A claim or a failed open found on the new directory's identity is
    /// that of a directory removed behind the database's back: the claim
    /// is replaced and the failure forgotten.
    ///
    /// # Errors
    ///
    /// The I/O error of `create_dir` — `AlreadyExists` when something is
    /// at `dir` — or of the look at the directory made, which is then
    /// removed again.
    pub(super) fn make_and_claim<'a>(
        &'a self,
        name: &str,
        dir: &Path,
    ) -> std::io::Result<DirClaim<'a>> {
        let mut by_dir = self.by_dir.lock();
        std::fs::create_dir(dir)?;
        let id = dir_id(dir).inspect_err(|_| {
            let _ = std::fs::remove_dir(dir);
        })?;
        by_dir.insert(id.clone(), name.to_string());
        drop(by_dir);
        // A failure remembered under this identity is that of a directory
        // that is gone: the one just made holds nothing that failed.
        self.failed.lock().remove(&id);
        Ok(self.claimed(id, name, true))
    }

    /// Renames the directory `from`, which `claim` holds, to `to`, under
    /// the lock of the claims, and keeps it claimed at its new place: a
    /// getter of a name that leads to `to` finds nothing there, or the
    /// directory claimed. On Unix a rename keeps the identity; elsewhere it
    /// is read again at `to`.
    ///
    /// A rename onto a directory that holds anything fails, and so does a
    /// rename onto a file or a link; on Unix, one onto an empty directory
    /// replaces it.
    ///
    /// # Errors
    ///
    /// The I/O error of the rename: `from` is then where it was.
    pub(super) fn move_claimed(
        &self,
        claim: &mut DirClaim<'_>,
        from: &Path,
        to: &Path,
    ) -> std::io::Result<()> {
        let mut by_dir = self.by_dir.lock();
        std::fs::rename(from, to)?;
        let id = dir_id(to).unwrap_or_else(|_| claim.id.clone());
        by_dir.remove(&claim.id);
        by_dir.insert(id.clone(), claim.name.clone());
        drop(by_dir);
        claim.id = id;
        Ok(())
    }

    fn claimed(&self, id: DirId, name: &str, given_back_on_drop: bool) -> DirClaim<'_> {
        DirClaim {
            dirs: self,
            id,
            name: name.to_string(),
            given_back_on_drop,
        }
    }

    /// Gives back every directory `name` holds: its collection is deleted.
    /// The refusals logged in its favour are forgotten with it.
    pub(super) fn release(&self, name: &str) {
        self.by_dir.lock().retain(|_, holder| holder != name);
        self.refused.lock().retain(|_, holder| holder != name);
    }

    /// Whether the refusal of `name`, whose directory `holder` holds, is
    /// news: not logged yet for that holder. Remembered as logged.
    pub(super) fn refusal_is_news(&self, name: &str, holder: &str) -> bool {
        let mut refused = self.refused.lock();
        if refused.get(name).is_some_and(|logged| logged == holder) {
            return false;
        }
        if refused.len() >= REFUSALS_KEPT {
            refused.clear();
        }
        refused.insert(name.to_string(), holder.to_string());
        true
    }

    /// Remembers that the collection in `dir` could not be opened, and
    /// why; `true` when that is news — a first failure, or another reason.
    ///
    /// What it remembered of directories that are gone, or replaced, is
    /// dropped here, so the memory holds only directories on disk as of
    /// the last failure.
    pub(super) fn open_failed(&self, dir: &Path, why: &Unopened) -> bool {
        let Ok(id) = dir_id(dir) else {
            return true;
        };
        let mut failed = self.failed.lock();
        failed.retain(|known, failure| dir_id(&failure.dir).is_ok_and(|now| now == *known));
        let news = failed.get(&id).is_none_or(|known| known.why != *why);
        failed.insert(
            id,
            Failed {
                dir: dir.to_path_buf(),
                why: why.clone(),
            },
        );
        news
    }

    /// The failure remembered for `dir`, if its last open failed and
    /// `dir` is still that directory. A directory that is gone has none.
    pub(super) fn failure(&self, dir: &Path) -> Option<Remembered<'_>> {
        let id = dir_id(dir).ok()?;
        self.failed
            .lock()
            .contains_key(&id)
            .then_some(Remembered { dirs: self, id })
    }
}

impl Remembered<'_> {
    /// Forgets the failure: the directory is no longer a collection that
    /// cannot be opened — it was moved aside, or holds none any more.
    pub(super) fn forget(self) {
        self.dirs.failed.lock().remove(&self.id);
    }
}

impl DirClaim<'_> {
    /// Keeps the directory claimed: its collection is in a registry. What
    /// was remembered of a failed open of it is forgotten.
    pub(super) fn keep(mut self) {
        self.given_back_on_drop = false;
        self.dirs.failed.lock().remove(&self.id);
    }
}

impl Drop for DirClaim<'_> {
    fn drop(&mut self) {
        if !self.given_back_on_drop {
            return;
        }
        let mut by_dir = self.dirs.by_dir.lock();
        // Only the entry this claim made: one replaced since is another's.
        if by_dir
            .get(&self.id)
            .is_some_and(|holder| *holder == self.name)
        {
            by_dir.remove(&self.id);
        }
    }
}

#[cfg(test)]
#[path = "open_dirs_tests.rs"]
mod tests;
