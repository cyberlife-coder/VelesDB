//! Collection loading from disk at database startup.

use std::collections::HashMap;

use crate::storage::presence::{is_there, present};
use crate::Result;

use super::open_dirs::{dir_id, DirId};
use super::registration::{is_link, OnDisk};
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
        let first_names = self.first_names(&names);
        // The ones other processes have are waited for together.
        let dirs = names
            .iter()
            .filter_map(|name| self.collection_dir(name).ok());
        crate::index::dir_life::ask_for(dirs);
        for name in names {
            if self.load_collection(&name, &first_names) {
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
    fn data_dir_entries(&self) -> std::io::Result<Vec<std::fs::DirEntry>> {
        let mut entries =
            std::fs::read_dir(&self.data_dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_cached_key(|entry| {
            let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            (link, entry.file_name())
        });
        Ok(entries)
    }

    /// The first name of the directory `dir`, which `name` leads to, unless
    /// that is `name`: the first entry of the data directory, in the order they
    /// are loaded, that a collection can be called and that leads to it. The
    /// others are second names: a link, another spelling where the file system
    /// folds case, and of two mounts of one directory the second by name. A
    /// directory opened under one would be deleted under it, from under the
    /// first.
    ///
    /// Costs a look at each entry of the data directory, up to that one: the
    /// start-up load, which goes through all of them, looks at each once
    /// ([`Self::first_names`]).
    ///
    /// # Errors
    ///
    /// The I/O error of a data directory that cannot be read, when `name` is a
    /// link: a directory that is none is then taken for that of its name.
    pub(super) fn first_name(&self, name: &str, dir: &DirId) -> std::io::Result<Option<String>> {
        let entries = match self.data_dir_entries() {
            Err(_) if !is_link(&self.data_dir.join(name))? => return Ok(None),
            entries => entries?.into_iter(),
        };
        let mut names = entries
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
            .filter(|(name, _)| is_valid(name));
        let first = names.find(|(_, path)| dir_id(path).is_ok_and(|id| id == *dir));
        Ok(first.map(|(first, _)| first).filter(|first| first != name))
    }

    /// The first name ([`Self::first_name`]) of each directory that `names`,
    /// given in the order they are loaded, lead to.
    fn first_names(&self, names: &[String]) -> HashMap<DirId, String> {
        let mut first_names = HashMap::with_capacity(names.len());
        for name in names {
            if let Ok(id) = dir_id(&self.data_dir.join(name)) {
                first_names.entry(id).or_insert_with(|| name.clone());
            }
        }
        first_names
    }

    /// Loads the collection in the directory of `name`, under the name's
    /// lock, unless a registry holds the name; `true` when it was opened
    /// and registered.
    ///
    /// The open is the one a create or a delete runs when it looks again
    /// at a directory (`Database::open_unless_second`): a directory open
    /// under another name already is left to that name, and a collection
    /// that cannot be opened — its `config.json` included — is logged as
    /// an error and remembered for a later delete or create of the name.
    ///
    /// A directory that `first_names` does not hold was put in place since
    /// they were read: its first name is looked for.
    pub(super) fn load_collection(&self, name: &str, first_names: &HashMap<DirId, String>) -> bool {
        let _loading = self.names.lock(name);
        if self.collection_exists_in_registry(name) {
            return false;
        }
        let first_name = |id: &DirId| match first_names.get(id) {
            Some(first) => Ok((first != name).then(|| first.clone())),
            None => self.first_name(name, id),
        };
        match self.open_unless_second(name, first_name) {
            OnDisk::Opened => true,
            OnDisk::OpenAs(holder) => {
                let reason = crate::Error::second_name_reason(&holder);
                tracing::error!(name, "Not loaded: {reason}");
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
