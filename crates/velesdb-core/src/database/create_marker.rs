//! The marker a create writes in its collection's directory first and
//! removes last.
//!
//! A create makes the collection's directory, writes this marker in it and
//! makes both durable before it writes anything else; it removes the
//! marker once its `config.json`, the last file it writes, is durable
//! (`Reservation`, `Database::register_created`). A directory of the data
//! directory without `config.json` is therefore one of two things: a
//! create that did not finish, which holds the marker, or a directory the
//! database did not make — another program's state kept beside the
//! collections. That one is no collection and not the database's: nothing
//! moves, removes or lists it, and a create or a delete of its name is
//! refused, naming it ([`Found::Foreign`]).

use std::io;
use std::path::Path;

use crate::storage::atomic_write::sync_parent_directory;

/// The marker's file name in a collection's directory.
pub(super) const NAME: &str = ".create-pending";

/// Writes the marker in `dir`, which a create just made, and makes it
/// durable together with `dir`'s own entry in the data directory.
///
/// # Errors
///
/// The I/O error of the write or of a sync.
pub(super) fn write(dir: &Path) -> io::Result<()> {
    let marker = dir.join(NAME);
    std::fs::File::create(&marker)?.sync_all()?;
    sync_parent_directory(&marker)?;
    sync_parent_directory(dir)
}

/// Removes the marker from `dir`, whose `config.json` is durable: the
/// directory holds a collection. A marker that is not there is removed
/// already.
///
/// # Errors
///
/// The I/O error of the removal or of the directory's sync.
pub(super) fn clear(dir: &Path) -> io::Result<()> {
    let marker = dir.join(NAME);
    match std::fs::remove_file(&marker) {
        Ok(()) => sync_parent_directory(&marker),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// What is at the path of a name's directory, as `config.json` and the
/// marker tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    /// Nothing, or a directory holding `config.json`: the place of a
    /// collection, or a collection.
    NothingOrCollection,
    /// A directory of the data directory itself — no link — holding the
    /// marker and no `config.json`: a create that did not finish.
    InterruptedCreate,
    /// Something without `config.json` that the database did not make: a
    /// directory without the marker, a link to one, a file. No collection,
    /// and not the database's to move or remove.
    Foreign,
}

/// What is at `dir`.
///
/// # Errors
///
/// The I/O error of a path that cannot be looked at.
pub(super) fn look_at(dir: &Path) -> io::Result<Found> {
    let Some(entry) = present(std::fs::symlink_metadata(dir))? else {
        return Ok(Found::NothingOrCollection);
    };
    if !leads_to_a_directory(dir)? {
        return Ok(Found::Foreign);
    }
    look_inside(dir, entry.is_dir())
}

/// What the directory `dir` — a directory of its own, or behind a link —
/// holds: a collection, a create that did not finish, or neither.
fn look_inside(dir: &Path, of_its_own: bool) -> io::Result<Found> {
    if holds(dir, "config.json")? {
        return Ok(Found::NothingOrCollection);
    }
    // A link is never the database's: its create made a directory.
    if of_its_own && holds(dir, NAME)? {
        return Ok(Found::InterruptedCreate);
    }
    Ok(Found::Foreign)
}

/// Whether `dir` is a directory, or a link that leads to one.
fn leads_to_a_directory(dir: &Path) -> io::Result<bool> {
    Ok(present(std::fs::metadata(dir))?.is_some_and(|m| m.is_dir()))
}

/// Whether `dir` holds an entry `name`, whatever it is.
fn holds(dir: &Path, name: &str) -> io::Result<bool> {
    Ok(present(std::fs::symlink_metadata(dir.join(name)))?.is_some())
}

/// What was found at a path, `None` when nothing is there.
fn present(found: io::Result<std::fs::Metadata>) -> io::Result<Option<std::fs::Metadata>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
