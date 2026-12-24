//! Bytes an open could not read, kept beside the file they came from.
//!
//! An open that meets a file it cannot use — an edge snapshot that does not
//! decode, the tail of a WAL its replay stopped in front of, a sparse index
//! whose files contradict each other — does not delete it and does not
//! write over it: the bytes are the only copy of whatever was stored, and
//! someone may still recover them. They are kept under
//! `<file name>.unreadable-<unix milliseconds>` in the same directory, with
//! a `-<n>` suffix while that name is taken: an earlier quarantine is never
//! replaced.
//!
//! A collection directory whose collection cannot be opened is moved aside
//! whole under the same name scheme when the collection is dropped
//! ([`move_directory_aside`]).
//!
//! Nothing here is ever removed by the database.

use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::atomic_write::{replace_file, sync_parent_directory};
use super::presence::is_entry;

/// The current time as the quarantine names carry it.
pub(crate) fn unix_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Reserves `<file name>.unreadable-<millis>[-<n>]` beside `file`: creates
/// it, empty, under the first such name nothing answers to, and returns it
/// open for writing with its path.
fn reserve_beside(file: &Path, millis: u128) -> std::io::Result<(std::fs::File, PathBuf)> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let base = format!("{name}.unreadable-{millis}");
    let mut target = file.with_file_name(&base);
    let mut taken: u64 = 0;
    loop {
        let reserved = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target);
        match reserved {
            Ok(reserved) => return Ok((reserved, target)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                taken += 1;
                target = file.with_file_name(format!("{base}-{taken}"));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Moves `file` aside, to `<file name>.unreadable-<millis>[-<n>]` beside
/// it, and returns the new path.
///
/// The name is reserved first, as an empty file, so an earlier quarantine
/// is never replaced, even by one made in the same millisecond. A failed
/// directory sync after the rename is logged and the move kept: the rename
/// may not survive a crash, and the next open then finds `file` again and
/// moves it aside again. Nothing is lost.
///
/// # Errors
///
/// Returns the I/O error of the reservation or of the rename; `file` is
/// then where it was, and the reservation is removed.
pub(crate) fn move_aside_at(file: &Path, millis: u128) -> std::io::Result<PathBuf> {
    let (reserved, target) = reserve_beside(file, millis)?;
    drop(reserved);
    if let Err(e) = replace_file(file, &target) {
        // Nothing was moved: the empty reservation would only mislead.
        let _ = std::fs::remove_file(&target);
        return Err(e);
    }
    if let Err(error) = sync_parent_directory(&target) {
        tracing::warn!(
            quarantined = %target.display(),
            %error,
            "a file moved aside is not synced to disk yet"
        );
    }
    Ok(target)
}

/// Writes `bytes` to `<file name>.unreadable-<unix milliseconds>[-<n>]`
/// beside `file`, durably, and returns the path: what an open does with
/// the part of a file it is about to cut off.
///
/// # Errors
///
/// Returns the I/O error of the reservation, the write, its fsync or the
/// directory sync, and what was written is removed. The caller then cuts nothing: bytes that are not kept
/// durably are not removed from where they are.
pub(crate) fn keep_bytes_beside(file: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    keep_beside(file, |kept| kept.write_all(bytes))
}

/// [`keep_bytes_beside`] for the `parts` of `file` itself, copied one after
/// the other.
///
/// # Errors
///
/// As [`keep_bytes_beside`], or the I/O error of reading `file`.
pub(crate) fn keep_parts_beside(file: &Path, parts: &[Range<u64>]) -> std::io::Result<PathBuf> {
    let mut source = std::fs::File::open(file)?;
    keep_beside(file, |kept| {
        for part in parts {
            source.seek(SeekFrom::Start(part.start))?;
            let len = part.end - part.start;
            if std::io::copy(&mut (&source).take(len), kept)? < len {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(())
    })
}

/// Reserves a name beside `file`, and has `write` fill it, durably.
fn keep_beside(
    file: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    let (mut kept, target) = reserve_beside(file, unix_millis())?;
    let written = write(&mut kept).and_then(|()| kept.sync_all());
    drop(kept);
    #[cfg(test)]
    hooks::written();
    if let Err(error) = written.and_then(|()| sync_parent_directory(&target)) {
        // The bytes stay where they are: a copy of them would only mislead.
        let _ = std::fs::remove_file(&target);
        return Err(error);
    }
    Ok(target)
}

/// Moves the directory `dir` aside whole, to
/// `<directory name>.unreadable-<unix milliseconds>` beside it, with a
/// `-<n>` suffix while that name is taken, and returns the new path.
///
/// Nothing in the directory is read, changed or removed. The rename is
/// made durable as [`move_aside_at`] makes its own (the parent directory
/// synced; a failed sync is logged and the move kept).
///
/// # Errors
///
/// Returns the I/O error of the rename; `dir` is then where it was.
pub(crate) fn move_directory_aside(dir: &Path) -> std::io::Result<PathBuf> {
    move_directory_aside_at(dir, unix_millis())
}

/// [`move_directory_aside`] at a given time, for tests.
///
/// A name is free when nothing answers to it, a dangling link included. A
/// directory created under it since is not replaced unless it is empty:
/// a rename onto a directory that holds anything fails.
pub(crate) fn move_directory_aside_at(dir: &Path, millis: u128) -> std::io::Result<PathBuf> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let base = format!("{name}.unreadable-{millis}");
    let mut target = dir.with_file_name(&base);
    let mut taken: u64 = 0;
    while is_entry(&target)? {
        taken += 1;
        target = dir.with_file_name(format!("{base}-{taken}"));
    }
    std::fs::rename(dir, &target)?;
    if let Err(error) = sync_parent_directory(&target) {
        tracing::warn!(
            quarantined = %target.display(),
            %error,
            "a directory moved aside is not synced to disk yet"
        );
    }
    Ok(target)
}

/// Whether `name` is one this module gives to what it moves aside or
/// keeps: `<name>.unreadable-<…>`.
pub(crate) fn is_quarantine_name(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().contains(".unreadable-")
}

#[cfg(test)]
#[path = "quarantine_hooks.rs"]
pub(crate) mod hooks;

#[cfg(test)]
#[path = "quarantine_tests.rs"]
mod quarantine_tests;
