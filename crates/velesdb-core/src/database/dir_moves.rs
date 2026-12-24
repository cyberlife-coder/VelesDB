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
//! from there ([`move_aside_for_delete`], [`remove_or_log`]). Until the
//! rename the collection is whole under its name; after it, nothing is.
//!
//! A collection's name never starts with a dot, so no collection is ever
//! under such a name: what is there is the database's own leftover — a
//! removal a crash stopped, or one that failed — and the database's open
//! removes it before it loads any collection ([`sweep`]).

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::storage::atomic_write::sync_parent_directory;

/// The prefix of a create's staging directory.
pub(super) const CREATING: &str = ".creating-";

/// The prefix of a collection directory a delete moved aside.
pub(super) const DELETING: &str = ".deleting-";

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

/// Renames the collection directory `dir` aside, to
/// `.deleting-<token>-<name>` beside it, and makes the rename durable;
/// `Ok(None)` when nothing is at `dir`. A link is moved as a link: what it
/// leads to goes with its removal ([`remove`]).
///
/// # Errors
///
/// The I/O error of the rename: `dir` is then where it was, whole. A
/// failed sync of the data directory is logged and the move kept: a crash
/// may then undo it, and the collection is found whole again.
pub(super) fn move_aside_for_delete(dir: &Path) -> io::Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let aside = dir.with_file_name(format!("{DELETING}{}-{name}", token()));
    #[cfg(test)]
    super::open_hooks::reached(super::open_hooks::At::Moving);
    #[cfg(test)]
    super::open_hooks::refused(super::open_hooks::Step::MoveAside)?;
    std::fs::rename(dir, &aside)?;
    synced(&aside);
    Ok(Some(aside))
}

/// Logs a move in the data directory whose sync failed: the move stands,
/// and may not survive a crash.
pub(super) fn synced(moved: &Path) {
    if let Err(error) = sync_parent_directory(moved) {
        tracing::warn!(
            path = %moved.display(),
            %error,
            "a move in the data directory is not synced to disk yet"
        );
    }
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
/// directory a delete moved aside ([`is_leftover`]). An open on a
/// staging directory a crash left loads nothing of it: the collection was
/// not under its name yet. For the database's
/// open, which holds the data directory's lock, before it loads any
/// collection. A leftover that cannot be removed is logged, and the next
/// open tries again.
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
    for entry in entries.flatten() {
        if is_leftover(&entry.file_name()) {
            remove_or_log(&entry.path());
        }
    }
}
