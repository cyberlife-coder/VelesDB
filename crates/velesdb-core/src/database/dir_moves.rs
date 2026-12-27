//! The moves that keep a create and a delete of a collection whole, and
//! the leftovers the database's open removes.
//!
//! A create does not build a collection under its name: a create stopped
//! part way left a directory there that was neither the collection nor
//! nothing. It builds it in a staging directory of its own,
//! `.creating-<unix ms>-<n>/<name>` in the data directory
//! ([`make_staging`]), and renames it onto the name, in one step, once its
//! `config.json`, the last file it writes, is durable
//! (`registration::Reservation`). Until the rename nothing is under the
//! name; after it, the whole collection is.
//!
//! A delete does not remove a collection's directory where it is: a
//! removal stopped part way — by a crash, or a file that cannot be
//! removed — left a directory under the name that was neither the
//! collection nor nothing, and a handle kept on it went on writing there.
//! The directory is renamed aside first, in one step, to
//! `.deleting-<unix ms>-<n>-<name>` in the data directory, and removed
//! from there. Until the rename the collection is whole under its name;
//! after it, nothing is.
//!
//! The rename is made with the collection open, so that a delete refused
//! has changed nothing. Windows refuses it then — a directory with a file
//! open or mapped in it is not renamed — and so can a mount point. The
//! delete is then committed inside the directory: its `config.json` is
//! renamed to [`TOMBSTONE`] ([`commit_delete`]). A directory without
//! `config.json` is no collection, to 8.2.0 neither; one with the
//! tombstone is a deleted one ([`is_deleted`]), and no getter, list, load
//! or second delete sees a collection there. What it holds is removed once
//! the database closed its handle, or, while Windows keeps a file another
//! handle has open or mapped, by the next create of the name or the next open
//! ([`remove_deleted`]). The tombstone goes last, with the directory.
//!
//! A directory with both `config.json` and the tombstone is a collection:
//! a delete renames the one to the other, so the database never makes the
//! pair, and whoever put a `config.json` back — by hand, from a backup, or
//! with a create by path — means the collection to live. Taken for a
//! deleted one, it would be removed.
//!
//! Nothing is removed before the rename that committed the delete is on
//! disk: a power cut finds the collection whole, or deleted.
//!
//! A collection's name never starts with a dot, so no collection is ever
//! under a `.creating-` or `.deleting-` name: what is there is the
//! database's own leftover — a removal a crash stopped, or one that failed
//! — and the database's open removes it, and every deleted directory left
//! under a collection's name, before it loads any collection ([`sweep`]).

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::storage::atomic_write::sync_parent_directory;
use crate::storage::presence::present;

/// The prefix of a create's staging directory.
pub(super) const CREATING: &str = ".creating-";

/// The prefix of a collection directory a delete moved aside.
pub(super) const DELETING: &str = ".deleting-";

/// What a delete renames a collection's `config.json` to when it cannot
/// rename its directory.
pub(super) const TOMBSTONE: &str = ".velesdb-deleted";

/// What tells two leftovers of one prefix apart: the time, and a count of
/// the process, so two made in one millisecond differ.
fn token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n}", crate::storage::quarantine::unix_millis())
}

/// Makes a create's staging directory, `.creating-<token>` in the data
/// directory `data_dir`, and returns it.
///
/// # Errors
///
/// The I/O error of the directory's creation.
pub(super) fn make_staging(data_dir: &Path) -> io::Result<PathBuf> {
    let staging = data_dir.join(format!("{CREATING}{}", token()));
    std::fs::create_dir(&staging)?;
    Ok(staging)
}

/// Commits the delete of the collection directory `dir`, in one step, and
/// removes nothing: renames it aside, or, where that is refused, its
/// `config.json` to [`TOMBSTONE`] (module documentation). Returns where the
/// deleted collection's files are, for [`let_go`] once they are closed;
/// `None` when nothing is at `dir`, or when the rename is not on disk yet —
/// a crash may then undo it, and finds the collection whole.
///
/// # Errors
///
/// The I/O errors of both renames, or of the look at `dir`: `dir` is then
/// as it was.
pub(super) fn commit_delete(dir: &Path) -> io::Result<Option<PathBuf>> {
    if present(std::fs::symlink_metadata(dir))?.is_none() {
        return Ok(None);
    }
    let renamed = match move_aside(dir) {
        Ok(aside) => aside,
        Err(refused) => bury(dir).map_err(|error| {
            let both = format!("{refused}; its config.json cannot be renamed either: {error}");
            io::Error::new(refused.kind(), both)
        })?,
    };
    let durable = synced(&renamed);
    let deleted = if renamed.ends_with(TOMBSTONE) {
        dir.to_path_buf()
    } else {
        renamed
    };
    Ok(durable.then_some(deleted))
}

/// Renames the directory `dir` aside, to `.deleting-<token>-<name>` beside
/// it, and returns that path. A link is moved as a link: what it leads to
/// goes with its removal ([`remove`]).
fn move_aside(dir: &Path) -> io::Result<PathBuf> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let aside = dir.with_file_name(format!("{DELETING}{}-{name}", token()));
    #[cfg(test)]
    super::open_hooks::refused(super::open_hooks::Step::MoveAside)?;
    std::fs::rename(dir, &aside)?;
    Ok(aside)
}

/// Renames the `config.json` of `dir` to [`TOMBSTONE`], and returns the
/// tombstone's path.
fn bury(dir: &Path) -> io::Result<PathBuf> {
    let tombstone = dir.join(TOMBSTONE);
    #[cfg(test)]
    super::open_hooks::refused(super::open_hooks::Step::Bury)?;
    std::fs::rename(dir.join("config.json"), &tombstone)?;
    Ok(tombstone)
}

/// Whether `dir` is a collection directory a delete left under its name:
/// one with the tombstone and no `config.json` (module documentation).
///
/// # Errors
///
/// The I/O error of a path that cannot be looked at.
pub(super) fn is_deleted(dir: &Path) -> io::Result<bool> {
    let holds = |name: &str| present(std::fs::symlink_metadata(dir.join(name)));
    Ok(
        present(std::fs::metadata(dir))?.is_some_and(|found| found.is_dir())
            && holds(TOMBSTONE)?.is_some()
            && holds("config.json")?.is_none(),
    )
}

/// Removes the deleted directory `dir` ([`is_deleted`]) from under its
/// collection's name: renamed aside, then removed. Where it cannot be
/// renamed it is emptied of what can be removed, all but the tombstone, and
/// the rename tried again: Windows removes a file that is open, unless it is
/// mapped or whoever opened it does not share its removal, and renames the
/// directory once no such file is left in it.
///
/// # Errors
///
/// The I/O error of the sync of the tombstone, with nothing removed, or of
/// the second rename: `dir` is then still there, and still deleted.
pub(super) fn remove_deleted(dir: &Path) -> io::Result<()> {
    sync_parent_directory(&dir.join(TOMBSTONE))?;
    let aside = move_aside(dir).or_else(|_| {
        empty(dir);
        move_aside(dir)
    })?;
    if synced(&aside) {
        remove_or_log(&aside);
    }
    Ok(())
}

/// Removes everything in the deleted directory `dir` but the tombstone. A
/// file that cannot be removed is left: whoever removes `dir` finds it.
fn empty(dir: &Path) {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for entry in entries.filter(|entry| entry.file_name() != TOMBSTONE) {
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let _ = if is_dir {
            std::fs::remove_dir_all(entry.path())
        } else {
            std::fs::remove_file(entry.path())
        };
    }
}

/// Removes what is left of a deleted collection at `path`, where
/// [`commit_delete`] put it or a crash left it. What cannot be removed is
/// logged, and removed by the next open or the next create of the name.
pub(super) fn let_go(path: &Path) {
    if path.file_name().is_some_and(is_leftover) {
        remove_or_log(path);
    } else if let Err(error) = remove_deleted(path) {
        tracing::warn!(
            path = %path.display(),
            %error,
            "a deleted collection's files could not be removed: the next create of its name, \
             or the next open, removes them"
        );
    }
}

/// Makes a move in the data directory durable; `false`, logged, when that
/// failed: the move stands, and may not survive a crash.
pub(super) fn synced(moved: &Path) -> bool {
    let synced = sync_parent_directory(moved);
    if let Err(error) = &synced {
        tracing::warn!(
            path = %moved.display(),
            %error,
            "a move in the data directory is not synced to disk yet"
        );
    }
    synced.is_ok()
}

/// Removes the leftover at `path` — a directory a delete moved aside, or a
/// create's staging directory — with everything in it. A link to a
/// directory loses the directory it leads to, then the link: a delete
/// removes the collection, wherever its directory was put. Nothing at
/// `path` is not an error.
///
/// # Errors
///
/// The I/O error of the removal, which may have removed part of it.
pub(super) fn remove(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    super::open_hooks::refused(super::open_hooks::Step::RemoveLeftover)?;
    let is_link = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_symlink(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !is_link {
        return std::fs::remove_dir_all(path);
    }
    remove_directory_behind(path)?;
    // A link to a directory is a file on Unix and a directory on Windows.
    std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
}

/// Removes the directory `link` leads to; a link that leads nowhere has
/// none.
fn remove_directory_behind(link: &Path) -> io::Result<()> {
    match std::fs::canonicalize(link) {
        Ok(target) => std::fs::remove_dir_all(target),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes the leftover at `path` ([`remove`]). A removal that fails is
/// logged: the leftover holds no collection, and the database's next open
/// removes it ([`sweep`]).
pub(super) fn remove_or_log(path: &Path) {
    if let Err(error) = remove(path) {
        tracing::warn!(
            path = %path.display(),
            %error,
            "a leftover in the data directory could not be removed: the next open removes it"
        );
    }
}

/// Whether the entry `name` of the data directory is a leftover of the
/// database's own: a name no collection can have, under one of its
/// prefixes.
pub(super) fn is_leftover(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with(DELETING) || name.starts_with(CREATING))
}

/// Removes every leftover of the data directory `data_dir` — what a crash
/// or a failed removal left there: a create's staging directory, a
/// directory a delete moved aside ([`is_leftover`]), one it left under the
/// collection's name ([`is_deleted`]). An open on a
/// staging directory a crash left loads nothing of it: the collection was
/// not under its name yet. For the database's
/// open, which holds the data directory's lock, before it loads any
/// collection. A leftover that cannot be removed is logged, and the next
/// open tries again. Nothing is removed unless the moves of the last
/// process are on disk.
pub(super) fn sweep(data_dir: &Path) {
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(
                path = %data_dir.display(),
                %error,
                "the data directory could not be read for leftovers"
            );
            return;
        }
    };
    let left: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    // One that cannot be looked at is no leftover: the load says what is
    // wrong with it.
    let left = left.iter().filter(|path| {
        path.file_name().is_some_and(is_leftover) || is_deleted(path).unwrap_or(false)
    });
    let mut left = left.peekable();
    if left.peek().is_some() && synced(&data_dir.join(DELETING)) {
        left.for_each(|path| let_go(path));
    }
}
