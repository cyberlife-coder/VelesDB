//! Collection loading from disk at database startup.

use crate::storage::presence::{is_there, present};
use crate::Result;

use super::registration::OnDisk;
use super::Database;

/// What the database `owner` stands for does of the collection directory
/// `dir` before it opens the collection there: it holds `velesdb.lock`, and no
/// handle on it.
///
/// The directory's life ends (`index::dir_life`): a handle opened by the path,
/// or kept from a database closed since, writes nothing more: every write
/// through it is refused from here on, its drop leaves the files as they are,
/// and the directory is free for the open that follows.
///
/// # Errors
///
/// [`Error::CollectionInUse`](crate::Error::CollectionInUse) when the
/// collection is another open database's, which a link leads to.
pub(super) fn take_over(dir: &std::path::Path, owner: &std::sync::Arc<()>) -> Result<()> {
    crate::index::dir_life::check_free_of_others(dir, owner)?;
    crate::index::wal_appender::forget_dir(dir);
    Ok(())
}

impl Database {
    /// Loads existing collections from disk.
    ///
    /// # Deprecation note
    ///
    /// **This method is called automatically by [`Database::open`].**
    /// There is no need to call it manually. It is kept public only for
    /// backward compatibility with code that relied on the old two-step pattern.
    ///
    /// Called on a database in use, it opens the collection directories no
    /// registry holds, each under its name's lock, as a getter of that
    /// name would: it waits for a create, a delete or a lazy open of the
    /// name in progress, and then leaves alone a name that is registered.
    ///
    /// # Errors
    ///
    /// Returns an error if collection directories cannot be read.
    pub fn load_collections(&self) -> Result<()> {
        let mut loaded_count: usize = 0;

        for entry in self.data_dir_entries()? {
            if let Some(name) = Self::loadable_collection_name(&entry) {
                if self.load_collection(&name) {
                    loaded_count += 1;
                }
            }
        }

        // Bump schema_version if at least one collection was loaded from disk (C-3).
        //
        // This ensures that any plan key built before load_collections() ran
        // (schema_version = 0) will never match a key built after it
        // (schema_version >= 1), preventing the plan cache from serving a stale
        // plan for a collection that was not yet visible in the registry.
        if loaded_count > 0 {
            self.schema_version
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        Ok(())
    }

    /// The entries of the data directory in the order they are loaded:
    /// directories before links to directories, each by name.
    ///
    /// Two entries can lead to one directory — a collection and a link to
    /// it. It is loaded once, under the first that claims it
    /// (the `open_dirs` field): the directory's own name, whatever order
    /// the file system lists them in.
    fn data_dir_entries(&self) -> Result<Vec<std::fs::DirEntry>> {
        let mut entries =
            std::fs::read_dir(&self.data_dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_cached_key(|entry| {
            let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            (link, entry.file_name())
        });
        Ok(entries)
    }

    /// Returns the collection name if the directory entry may hold a
    /// collection to load: a directory that contains `config.json` and has
    /// a valid collection name. Directories with invalid names are skipped
    /// with a warning — except a collection directory a delete moved aside
    /// (`storage::quarantine`, `dir_moves`), which is no collection and is
    /// expected.
    /// A directory without `config.json` is not the database's: skipped,
    /// and left as it is.
    fn loadable_collection_name(entry: &std::fs::DirEntry) -> Option<String> {
        let path = entry.path();
        if !leads_to_a_directory(&path)
            || crate::storage::quarantine::is_quarantine_name(&entry.file_name())
            || super::dir_moves::is_leftover(&entry.file_name())
        {
            return None;
        }
        // One that cannot be looked at is there: the open says what is wrong.
        if !is_there(&path.join("config.json")).unwrap_or(true) {
            return None;
        }
        Self::validated_collection_name(&path)
    }

    /// Extracts and validates the collection name from a directory path.
    ///
    /// Returns `None` if the directory name is not valid UTF-8 or fails
    /// collection name validation (logged as a warning).
    fn validated_collection_name(path: &std::path::Path) -> Option<String> {
        let name = path.file_name()?.to_str()?.to_string();
        if crate::validation::validate_collection_name(&name).is_err() {
            tracing::warn!(
                name = %name,
                path = %path.display(),
                "Skipping directory with invalid collection name"
            );
            return None;
        }
        Some(name)
    }

    /// Loads the collection in the directory of `name`, under the name's
    /// lock, unless a registry holds the name; `true` when it was opened
    /// and registered.
    ///
    /// The open is the one a create or a delete runs when it looks again
    /// at a directory (`Database::open_any_from_disk`): a directory open
    /// under another name already is left to that name, and a collection
    /// that cannot be opened — its `config.json` included — is logged as
    /// an error and remembered for a later delete or create of the name.
    fn load_collection(&self, name: &str) -> bool {
        let _loading = self.names.lock(name);
        if self.collection_exists_in_registry(name) {
            return false;
        }
        match self.open_any_from_disk(name) {
            OnDisk::Opened => true,
            OnDisk::OpenAs(holder) => {
                tracing::error!(
                    name,
                    "Not loaded: its directory is open as collection '{holder}'"
                );
                false
            }
            OnDisk::Nothing | OnDisk::Unopenable(_) => false,
        }
    }

    /// Flushes all collections including `vectors.idx` serialization.
    ///
    /// Issue #423: Uses `flush_full()` to ensure the vector index file is
    /// up-to-date, avoiding a full WAL replay on the next startup. This is
    /// the correct method for graceful shutdown.
    ///
    /// Best-effort: logs warnings for individual flush failures but continues
    /// flushing remaining collections. Returns the count of failures.
    ///
    /// No registry is locked while a collection is flushed; one deleted
    /// meanwhile is skipped, and is no failure.
    pub fn flush_all(&self) -> usize {
        self.flush_each(true).len()
    }

    /// Flushes every registered collection, fully or fast, through a handle
    /// on it ([`Self::handles`]), and returns the failures, each logged.
    ///
    /// A collection deleted since the handle was taken has nothing to flush:
    /// it is skipped, and is no failure.
    pub(super) fn flush_each(&self, full: bool) -> Vec<crate::Error> {
        let mut failures = Vec::new();
        let handles = self.handles();
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Flushing);
        for (name, coll) in handles {
            let flushed = if full {
                coll.flush_full()
            } else {
                coll.flush()
            };
            match flushed {
                Ok(()) | Err(crate::Error::CollectionDropped(_)) => {}
                Err(error) => {
                    tracing::warn!(%error, collection = %name, "Failed to flush collection");
                    failures.push(error);
                }
            }
        }
        failures
    }
}

/// Whether the entry at `path` leads to a directory. One that cannot be
/// looked at is logged and not loaded; a create of its name is refused.
fn leads_to_a_directory(path: &std::path::Path) -> bool {
    match present(std::fs::metadata(path)) {
        Ok(found) => found.is_some_and(|found| found.is_dir()),
        Err(error) => {
            tracing::error!(path = %path.display(), %error, "Not loaded: it cannot be looked at");
            false
        }
    }
}
