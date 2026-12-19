//! Collection loading from disk at database startup.

use crate::collection::{GraphCollection, MetadataCollection, VectorCollection};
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
    /// A directory without `config.json` that holds a create's marker,
    /// under a name a create could have made, is a create that did not
    /// finish: its name is returned too, and its load moves it aside
    /// (`Database::open_any_from_disk`). Any other directory without
    /// `config.json` is not the database's: skipped, and left as it is.
    fn loadable_collection_name(entry: &std::fs::DirEntry) -> Option<String> {
        let path = entry.path();
        if !path.is_dir()
            || crate::storage::quarantine::is_quarantine_name(&entry.file_name())
            || super::dir_moves::is_leftover(&entry.file_name())
        {
            return None;
        }
        if !path.join("config.json").exists() {
            let found = super::create_marker::look_at(&path).ok()?;
            if found != super::create_marker::Found::InterruptedCreate {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            return crate::validation::validate_collection_name(&name)
                .is_ok()
                .then_some(name);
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
    /// The legacy `collections` registry is **not** iterated because it shares
    /// the same `Arc`'d inner storage as the typed registries. Flushing both
    /// would double-flush every collection, causing redundant I/O and
    /// potentially double-counting failures.
    pub fn flush_all(&self) -> usize {
        let mut failures: usize = 0;

        failures += flush_registry(&self.vector_colls, "vector");
        failures += flush_registry(&self.graph_colls, "graph");
        failures += flush_registry(&self.metadata_colls, "metadata");

        failures
    }
}

/// Flushes all collections in a registry, logging failures. Returns failure count.
fn flush_registry<T: Flushable>(
    registry: &parking_lot::RwLock<std::collections::HashMap<String, T>>,
    kind: &str,
) -> usize {
    let mut failures = 0;
    for (name, coll) in registry.read().iter() {
        if let Err(e) = coll.flush() {
            tracing::warn!(
                error = %e,
                collection = %name,
                "Failed to flush {kind} collection"
            );
            failures += 1;
        }
    }
    failures
}

/// Internal trait for deduplicating `flush_all` iteration across collection types.
///
/// Issue #423: Uses `flush_full()` to include `vectors.idx` serialization,
/// ensuring fast startup after graceful shutdown.
trait Flushable {
    fn flush(&self) -> crate::Result<()>;
}

impl Flushable for VectorCollection {
    fn flush(&self) -> crate::Result<()> {
        self.flush_full()
    }
}

impl Flushable for GraphCollection {
    fn flush(&self) -> crate::Result<()> {
        self.flush_full()
    }
}

impl Flushable for MetadataCollection {
    fn flush(&self) -> crate::Result<()> {
        self.flush_full()
    }
}
