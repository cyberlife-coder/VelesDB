//! The temporary files `atomic_write` writes a replacement in: their name,
//! their mode, and the ones a crash left.
//!
//! A replacement of `<name>` is written beside it in
//! `<name>.tmp.<6 random characters>`, then renamed over it. A process that
//! stops in between leaves the temporary file, which nothing reads again:
//! the next open of the directory by a database, which has the directory to
//! itself, removes it ([`sweep`]).
//!
//! # The mode
//!
//! The replacement takes the place of the file, so it has its mode: a
//! collection an administrator opened to a group, or closed to all but the
//! owner, stays so. It has its group too, which the mode speaks of. Where
//! the system does not let the process give the file to that group — it is
//! not a member — the group the file has instead and others keep the rights
//! both had: who was in the one may be in the other now, and no one gains
//! any. The owner is the process's, as of any file it creates. An access
//! control list is not kept: the replacement has the one its directory gives
//! a new file.
//!
//! A file that replaces none gets what the process gives a file it creates,
//! `0666` less the umask.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

use parking_lot::Mutex;

/// Between the name of the file and what makes the temporary one's unique.
const INFIX: &str = ".tmp.";

/// How many random characters end the name.
const RANDOM: usize = 6;

/// The names of the temporary files this process is writing: a sweep leaves
/// them. By name only, whatever path led to the directory; the random part
/// tells two apart, and one kept by mistake is removed by a later sweep. A
/// leaf lock, held to create a file and to sweep, never while one is
/// written.
static LIVE: Mutex<Vec<OsString>> = Mutex::new(Vec::new());

/// A temporary file being written. Dropped, it is removed if it was not
/// renamed, and no longer counted as being written.
pub(super) struct Temporary {
    // Before `_live`: a sweep finds it live, or gone.
    path: tempfile::TempPath,
    _live: Live,
}

impl Temporary {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

/// An entry of [`LIVE`], removed on drop.
struct Live(OsString);

impl Drop for Live {
    fn drop(&mut self) {
        let mut live = LIVE.lock();
        if let Some(at) = live.iter().position(|name| *name == self.0) {
            live.swap_remove(at);
        }
    }
}

/// Creates the temporary file of a replacement of `final_path`, beside it
/// in `dir`, with the mode the replacement is to have.
///
/// # Errors
///
/// The I/O error of the file's creation, or of the look at `final_path`.
pub(super) fn create(dir: &Path, final_path: &Path) -> io::Result<(std::fs::File, Temporary)> {
    let file_name = final_path.file_name().unwrap_or_default().to_string_lossy();
    #[cfg(test)]
    assert!(
        !dir.join("config.json").is_file() || crate::collection::is_replaced(&file_name),
        "the open of a collection would not sweep `{file_name}`: list it in `replaced_files`"
    );
    let prefix = format!("{file_name}{INFIX}");
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix).rand_bytes(RANDOM);
    #[cfg(unix)]
    let replaced = mode::of(final_path)?;
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(
        mode::to_create(replaced),
    ));
    let mut live = LIVE.lock();
    let (file, path) = builder.tempfile_in(dir)?.into_parts();
    let name = path.file_name().unwrap_or_default().to_os_string();
    live.push(name.clone());
    drop(live);
    let temporary = Temporary {
        path,
        _live: Live(name),
    };
    #[cfg(unix)]
    mode::keep(&file, replaced, mode::give_to_group)?;
    Ok((file, temporary))
}

/// Creates `path`, empty, to replace `final_path`, with the mode the
/// replacement is to have: for a replacement under a name its own recovery
/// knows, which no sweep removes (`compaction`). What is there already, a
/// link included, is removed, not written to: it may be another's.
///
/// # Errors
///
/// As [`create`], or that of the removal.
pub(super) fn create_named(path: &Path, final_path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    let replaced = mode::of(final_path)?;
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode::to_create(replaced));
    #[cfg(not(unix))]
    let _ = final_path;
    super::presence::present(std::fs::remove_file(path))?;
    let file = options.open(path)?;
    #[cfg(unix)]
    mode::keep(&file, replaced, mode::give_to_group)?;
    Ok(file)
}

/// The mode and the group of a replacement (module documentation). Windows
/// has neither: a file has what its directory gives it.
#[cfg(unix)]
mod mode {
    use std::fs::{File, Permissions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    use crate::storage::presence::present;

    /// What of a mode is a file's permissions.
    const PERMISSIONS: u32 = 0o777;

    /// The rights of a file to be replaced.
    #[derive(Clone, Copy)]
    pub(super) struct Rights {
        mode: u32,
        group: u32,
    }

    /// `mode` for a file of another group: its group and others are given the
    /// rights both have, as who was in the one may be in the other now.
    pub(super) fn without_group(mode: u32) -> u32 {
        let both = mode >> 3 & mode & 0o007;
        mode & !0o077 | both << 3 | both
    }

    /// The rights of the file `final_path` leads to, `None` when there is
    /// none.
    pub(super) fn of(final_path: &Path) -> io::Result<Option<Rights>> {
        let found = present(std::fs::metadata(final_path))?;
        Ok(found.map(|found| Rights {
            mode: found.permissions().mode() & PERMISSIONS,
            group: found.gid(),
        }))
    }

    /// The mode to create the replacement with: a file closed to others, or
    /// to all groups but its own, is at no time open to them in its temporary
    /// one.
    pub(super) fn to_create(replaced: Option<Rights>) -> u32 {
        replaced.map_or(0o666, |rights| without_group(rights.mode))
    }

    /// Gives `file` the rights of the file it replaces, by `give_to_group`
    /// (`fchown(2)`) where the groups differ.
    pub(super) fn keep(
        file: &File,
        replaced: Option<Rights>,
        give_to_group: impl FnOnce(&File, u32) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(Rights { mode, group }) = replaced else {
            return Ok(());
        };
        let created = file.metadata()?;
        let same_group = created.gid() == group || give_to_group(file, group).is_ok();
        let mode = if same_group {
            mode
        } else {
            without_group(mode)
        };
        if created.permissions().mode() & PERMISSIONS == mode {
            return Ok(());
        }
        file.set_permissions(Permissions::from_mode(mode))
    }

    /// `fchown(2)` to `group`, the owner left. The system lets a process
    /// give its file to a group it is a member of; root, to any.
    pub(super) fn give_to_group(file: &File, group: u32) -> io::Result<()> {
        std::os::unix::fs::fchown(file, None, Some(group))
    }
}

/// The name of the file the temporary file `name` was to replace, when it
/// is one: `<name>.tmp.<6 letters or digits>`.
fn replaced_by(name: &OsStr) -> Option<&str> {
    let (replaced, random) = name.to_str()?.rsplit_once(INFIX)?;
    let is_random = random.len() == RANDOM && random.bytes().all(|b| b.is_ascii_alphanumeric());
    is_random.then_some(replaced)
}

/// Removes the temporary files a crash left in `dir`: those of the files
/// `ours` knows, none this process is writing. Best effort: one that cannot
/// be removed is only disk space, and is logged.
pub(crate) fn sweep(dir: &Path, ours: impl Fn(&str) -> bool) {
    let live = LIVE.lock();
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let left = entries.filter(|entry| {
        let name = entry.file_name();
        replaced_by(&name).is_some_and(&ours)
            && !live.contains(&name)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    });
    for entry in left {
        if let Err(error) = std::fs::remove_file(entry.path()) {
            tracing::warn!(
                path = %entry.path().display(),
                %error,
                "a temporary file a crash left could not be removed"
            );
        }
    }
}

#[cfg(test)]
#[path = "temporary_files_tests.rs"]
mod tests;
