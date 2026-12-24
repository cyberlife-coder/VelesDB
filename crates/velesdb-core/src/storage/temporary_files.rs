//! The temporary files `atomic_write` writes a replacement in: their name,
//! their mode, and the ones a crash left.
//!
//! A replacement of `<name>` is written beside it in
//! `<name>.tmp.<6 random characters>`, then renamed over it. A process that
//! stops in between leaves the temporary file, which nothing reads again:
//! the next open of the directory removes it ([`sweep`]).
//!
//! # The mode
//!
//! The replacement takes the place of the file, so it has its mode: a
//! collection an administrator opened to a group, or closed to all but the
//! owner, stays so. A file that replaces none gets what the process gives a
//! file it creates, `0666` less the umask.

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
    let replaced = mode::before(&mut builder, final_path)?;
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
    mode::keep(&file, replaced)?;
    Ok((file, temporary))
}

/// The mode of a replacement (module documentation). Windows has none: a
/// file has what its directory gives it.
#[cfg(unix)]
mod mode {
    use std::fs::{File, Permissions};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use crate::storage::presence::present;

    /// What of a mode is a file's permissions.
    const PERMISSIONS: u32 = 0o777;

    /// The mode of the file `final_path` leads to, `None` when there is
    /// none, once `builder` creates with it: a file closed to others is at
    /// no time open to them in its temporary one.
    pub(super) fn before(
        builder: &mut tempfile::Builder<'_, '_>,
        final_path: &Path,
    ) -> io::Result<Option<u32>> {
        let replaced = present(std::fs::metadata(final_path))?
            .map(|found| found.permissions().mode() & PERMISSIONS);
        builder.permissions(Permissions::from_mode(replaced.unwrap_or(0o666)));
        Ok(replaced)
    }

    /// Gives `file` the mode of the file it replaces, where the umask took
    /// from it.
    pub(super) fn keep(file: &File, replaced: Option<u32>) -> io::Result<()> {
        let created = file.metadata()?.permissions().mode() & PERMISSIONS;
        match replaced {
            Some(mode) if mode != created => file.set_permissions(Permissions::from_mode(mode)),
            _ => Ok(()),
        }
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
