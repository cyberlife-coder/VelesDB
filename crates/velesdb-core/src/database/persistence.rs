//! Collection loading from disk at database startup.

use std::path::Path;

use crate::storage::presence::{is_there, present};
use crate::Result;

use super::registration::OnDisk;
use super::Database;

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

        let mut names = self.names_on_disk(|_| true)?;
        names.retain(|name| self.is_valid_or_said(name));
        // The ones other processes have are waited for together.
        let dirs = names
            .iter()
            .filter_map(|name| self.collection_dir(name).ok());
        crate::index::dir_life::ask_for(dirs);
        for name in names {
            if self.load_collection(&name) {
                loaded_count += 1;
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

    /// The names of the directories that may hold a collection, among those that
    /// are `wanted`, in the order they are loaded. One that is not is not looked
    /// at on disk.
    pub(super) fn names_on_disk(&self, wanted: impl Fn(&str) -> bool) -> Result<Vec<String>> {
        let entries = self.data_dir_entries()?.into_iter();
        let named =
            entries.filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry)));
        let held = named.filter(|(name, entry)| wanted(name) && may_hold_a_collection(entry));
        Ok(held.map(|(name, _)| name).collect())
    }

    /// Whether `name` is one a collection can have; the log says that the
    /// directory of another is skipped.
    fn is_valid_or_said(&self, name: &str) -> bool {
        let valid = is_valid(name);
        if !valid {
            #[cfg(test)]
            super::open_hooks::count(super::open_hooks::Counted::NamesSkipped);
            let path = self.data_dir.join(name);
            tracing::warn!(name, path = %path.display(), "Skipping directory with invalid collection name");
        }
        valid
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

    /// The first name of the directory `dir` of `name`, unless that is `name`:
    /// the one it has in the data directory, or, for a directory elsewhere,
    /// the first of the links to it, by name. The others are second names, a
    /// link or another spelling where the file system folds case. A
    /// directory opened under one would be deleted under it, from under the
    /// first.
    ///
    /// `None` also for a directory that cannot be looked at: its claim says why.
    ///
    /// Costs one path resolution for a directory of the data directory, and one
    /// for each link of the data directory for one elsewhere.
    pub(super) fn first_name(&self, name: &str, dir: &Path) -> Option<String> {
        let target = std::fs::canonicalize(dir).ok()?;
        let own = target
            .file_name()
            .filter(|_| target.parent() == Some(&self.data_dir));
        let first = match own.and_then(std::ffi::OsStr::to_str) {
            Some(own) if is_valid(own) => own.to_string(),
            _ => self.first_link_to(&target)?,
        };
        (first != name).then_some(first)
    }

    /// The first link to `target` in the data directory, by name.
    fn first_link_to(&self, target: &Path) -> Option<String> {
        let entries = self.data_dir_entries().ok()?.into_iter();
        let mut links = entries.filter(|entry| entry.file_type().is_ok_and(|t| t.is_symlink()));
        links.find_map(|link| {
            let name = link
                .file_name()
                .into_string()
                .ok()
                .filter(|name| is_valid(name))?;
            let leads_there = std::fs::canonicalize(link.path()).is_ok_and(|to| to == target);
            leads_there.then_some(name)
        })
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
                    "Not loaded: its directory is that of collection '{holder}'"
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

/// Whether a collection can be called `name`.
fn is_valid(name: &str) -> bool {
    crate::validation::validate_collection_name(name).is_ok()
}

/// Whether `entry` may hold a collection to load: a directory, or a link to
/// one, that contains `config.json`. One without it is not the database's, and
/// is left as it is; nor is one a delete moved aside (`storage::quarantine`,
/// `dir_moves`) a collection.
///
/// One that cannot be looked at may hold one: its open says what is wrong, and
/// a create of its name is refused.
fn may_hold_a_collection(entry: &std::fs::DirEntry) -> bool {
    let (name, path) = (entry.file_name(), entry.path());
    let moved_aside = crate::storage::quarantine::is_quarantine_name(&name)
        || super::dir_moves::is_leftover(&name);
    let is_directory =
        || present(std::fs::metadata(&path)).map(|found| found.is_some_and(|found| found.is_dir()));
    !moved_aside
        && is_directory().unwrap_or(true)
        && is_there(&path.join("config.json")).unwrap_or(true)
}
