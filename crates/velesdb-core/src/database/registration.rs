//! How a collection gets into a registry: the create that made it, or the
//! open of what is on disk — and what becomes of a directory whose open
//! fails.
//!
//! Every path here runs under the lock of the collection's name
//! (`name_locks`), taken by its caller, and claims the collection's
//! directory for that name (`open_dirs`).
//!
//! # A collection that cannot be opened
//!
//! It is in no registry: a getter answers `None`, a query finds no such
//! collection. Its directory is still on disk, so the name is not free —
//! a create of it is refused, with the reason the open failed
//! ([`Database::taken_on_disk_error`]). The failure is logged once, at
//! error level, and remembered for the directory. A delete of the name is
//! the way out: it moves the directory aside whole, under a quarantine
//! name, and the name is free again ([`Database::drop_unregistered`]).
//! Neither answers from memory alone: the directory is opened again
//! first, since it may have been repaired or removed in between.
//!
//! # A create that did not finish
//!
//! A directory without `config.json` — which a create writes last — holds
//! no collection: a create stopped before its end. The database's open, a
//! create and a delete of its name move it aside whole, under a quarantine
//! name, and the name is free ([`Database::free_interrupted_create`]). A
//! create that fails removes its directory and all it wrote.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::collection::{
    Collection, CollectionConfig, GraphCollection, MetadataCollection, VectorCollection,
};
use crate::{CollectionType, Error, Result};

use super::name_locks::NameLock;
use super::open_dirs::DirClaim;
use super::Database;

/// One of the three kinds of collection, each with its own registry.
pub(super) trait Kind: Clone + Sized {
    fn registry(db: &Database) -> &parking_lot::RwLock<HashMap<String, Self>>;
    fn inner(&self) -> &Collection;
    /// Whether a collection whose `config.json` is `config` is of this
    /// kind.
    fn stored_as(config: &CollectionConfig) -> bool;
    fn open(path: PathBuf) -> Result<Self>;
}

impl Kind for VectorCollection {
    fn registry(db: &Database) -> &parking_lot::RwLock<HashMap<String, Self>> {
        &db.vector_colls
    }
    fn inner(&self) -> &Collection {
        &self.inner
    }
    fn stored_as(config: &CollectionConfig) -> bool {
        config.graph_schema.is_none() && !config.metadata_only
    }
    fn open(path: PathBuf) -> Result<Self> {
        VectorCollection::open(path)
    }
}

impl Kind for GraphCollection {
    fn registry(db: &Database) -> &parking_lot::RwLock<HashMap<String, Self>> {
        &db.graph_colls
    }
    fn inner(&self) -> &Collection {
        &self.inner
    }
    fn stored_as(config: &CollectionConfig) -> bool {
        config.graph_schema.is_some()
    }
    fn open(path: PathBuf) -> Result<Self> {
        GraphCollection::open(path)
    }
}

impl Kind for MetadataCollection {
    fn registry(db: &Database) -> &parking_lot::RwLock<HashMap<String, Self>> {
        &db.metadata_colls
    }
    fn inner(&self) -> &Collection {
        &self.inner
    }
    fn stored_as(config: &CollectionConfig) -> bool {
        config.graph_schema.is_none() && config.metadata_only
    }
    fn open(path: PathBuf) -> Result<Self> {
        MetadataCollection::open(path)
    }
}

/// A name reserved for a create: its lock, held; its place under the cap
/// on the number of collections (`Database::creating`); and, once
/// [`directory`](Self::directory) made it, the collection's directory,
/// claimed for the name.
///
/// Dropped before the collection is registered — the create failed — it
/// gives all three back, and removes the directory with all the create
/// wrote in it: it made the directory (`create_dir`), so nothing else is
/// in it, and a directory left without `config.json` would hold the name
/// as an interrupted create ([`Database::free_interrupted_create`]).
pub(super) struct Reservation<'a> {
    db: &'a Database,
    lock: NameLock<'a>,
    counted: bool,
    made: Option<(PathBuf, DirClaim<'a>)>,
}

impl<'a> Reservation<'a> {
    /// A reservation of the name `lock` holds, counted in `creating` by
    /// the caller.
    pub(super) fn counted(db: &'a Database, lock: NameLock<'a>) -> Self {
        Self {
            db,
            lock,
            counted: true,
            made: None,
        }
    }

    pub(super) fn name(&self) -> &'a str {
        self.lock.name()
    }

    /// Makes the collection's directory and claims it for the name, in
    /// one step (`OpenDirs::make_and_claim`).
    ///
    /// `create_dir` is what decides between two creates whose names lead
    /// to one directory — a link beside it, another spelling on a file
    /// system that folds case: each holds its own name's lock, one makes
    /// the directory, and the other finds it made. And because the
    /// directory is claimed as it is made, a getter of such a name never
    /// finds it there and unclaimed.
    ///
    /// # Errors
    ///
    /// `Error::CollectionExists` when something is at the directory's path
    /// already; the I/O error when the directory cannot be made.
    pub(super) fn directory(&mut self) -> Result<PathBuf> {
        let name = self.name();
        let path = self.db.collection_dir(name)?;
        match self.db.open_dirs.make_and_claim(name, &path) {
            Ok(claim) => self.made = Some((path.clone(), claim)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::CollectionExists(name.to_string()));
            }
            Err(e) => return Err(e.into()),
        }
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::DirectoryMade);
        Ok(path)
    }

    /// Runs `insert`, which puts the collection in its registry, and
    /// passes the reservation's place under the cap to the registry entry
    /// in the same step, under `creating`: a create that counts in between
    /// counts the collection once.
    fn register(&mut self, insert: impl FnOnce()) {
        let mut creating = self.db.creating.lock();
        insert();
        *creating -= 1;
        drop(creating);
        self.counted = false;
        if let Some((_, claim)) = self.made.take() {
            claim.keep();
        }
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some((path, claim)) = self.made.take() {
            // Removed under the claim: no other name claims it meanwhile.
            if let Err(error) = std::fs::remove_dir_all(&path) {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "a create that failed could not remove its directory: the next \
                     open, create or delete of the name moves it aside"
                );
            }
            drop(claim);
        }
        if self.counted {
            *self.db.creating.lock() -= 1;
        }
    }
}

impl Database {
    /// Registers the collection a create made under `reserved`, releases
    /// the name, then tells the observer and moves the schema version.
    ///
    /// The observer is called, and the schema version moved, after the
    /// name's lock is released: the collection is in its registry by then,
    /// and an observer that calls back into the database does not find the
    /// name locked. A getter can therefore see the collection before the
    /// observer hears of it.
    pub(super) fn register_created<C: Kind>(
        &self,
        mut reserved: Reservation<'_>,
        coll: &C,
        kind: impl FnOnce() -> CollectionType,
    ) {
        let name = reserved.name();
        // Parity item E: thread the live LimitsConfig caps and guard-rails
        // into the collection as it is shared, so direct Collection::upsert /
        // search paths (used by every SDK/REST handler) enforce them.
        self.admit_collection(name, coll.inner(), || {
            reserved.register(|| {
                C::registry(self)
                    .write()
                    .insert(name.to_string(), coll.clone());
            });
        });
        // Registered: what waited for the name finds the collection.
        drop(reserved);

        if let Some(ref obs) = self.observer {
            obs.on_collection_created(name, &kind());
        }

        self.schema_version
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// The disk fallback of a getter of kind `C` ([`Database::open_once`]):
    /// opens the collection `name` if its `config.json` is of that kind,
    /// and admits it into the registry.
    ///
    /// An open that fails — a `config.json` that cannot be read or parsed
    /// included — is logged and remembered for the directory
    /// ([`Database::open_failed`]); the getter answers `None`, as for a
    /// name that is not there, and the next getter tries again.
    pub(super) fn open_from_disk<C: Kind>(&self, name: &str) -> Option<C> {
        self.open_once(
            name,
            || C::registry(self).read().get(name).cloned(),
            || {
                let path = self.collection_dir(name).ok()?;
                let config = self.config_of(name, &path).ok()??;
                if !C::stored_as(&config) {
                    return None;
                }
                self.open_and_admit::<C>(name, &path).ok()
            },
        )
    }

    /// Opens the collection in the directory of `name`, whatever its kind,
    /// and registers it. For a caller that holds the name's lock and found
    /// the name in no registry: the start-up load, and a create or a
    /// delete that looks again at a directory whose open failed.
    pub(super) fn open_any_from_disk(&self, name: &str) -> OnDisk {
        let Ok(path) = self.collection_dir(name) else {
            return OnDisk::Nothing;
        };
        let claim = match self.open_dirs.claim(name, &path) {
            Ok(Ok(claim)) => claim,
            Ok(Err(holder)) => return OnDisk::OpenAs(holder),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return OnDisk::Nothing,
            Err(e) => return OnDisk::Unopenable(format!("its directory cannot be looked at: {e}")),
        };
        let found = self.open_whatever_kind(name, &path);
        if matches!(found, OnDisk::Opened) {
            claim.keep();
        }
        found
    }

    /// Opens the collection in `path`, claimed for `name`, as the kind its
    /// `config.json` says.
    fn open_whatever_kind(&self, name: &str, path: &Path) -> OnDisk {
        let config = match self.config_of(name, path) {
            Ok(Some(config)) => config,
            Ok(None) => {
                // No collection here any more: nothing of one to remember.
                if let Some(remembered) = self.open_dirs.failure(path) {
                    remembered.forget();
                }
                // A create that did not finish: its name is free.
                if let Err(error) = self.move_interrupted_create_aside(name, path) {
                    tracing::error!(
                        collection = name,
                        path = %path.display(),
                        %error,
                        "a create that did not finish could not be moved aside"
                    );
                }
                return OnDisk::Nothing;
            }
            Err(reason) => return OnDisk::Unopenable(reason),
        };
        match self.open_as_stored(name, path, &config) {
            Ok(()) => OnDisk::Opened,
            Err(reason) => OnDisk::Unopenable(reason),
        }
    }

    fn open_as_stored(
        &self,
        name: &str,
        path: &Path,
        config: &CollectionConfig,
    ) -> std::result::Result<(), String> {
        if GraphCollection::stored_as(config) {
            self.open_and_admit::<GraphCollection>(name, path).map(drop)
        } else if MetadataCollection::stored_as(config) {
            self.open_and_admit::<MetadataCollection>(name, path)
                .map(drop)
        } else {
            self.open_and_admit::<VectorCollection>(name, path)
                .map(drop)
        }
    }

    /// Opens the collection of kind `C` in `path` and admits it into its
    /// registry under `name`. A failure is logged and remembered
    /// ([`Database::open_failed`]) and returned as its reason.
    fn open_and_admit<C: Kind>(&self, name: &str, path: &Path) -> std::result::Result<C, String> {
        let coll = C::open(path.to_path_buf()).map_err(|error| {
            let reason = error.to_string();
            self.open_failed(name, path, &reason);
            reason
        })?;
        // Parity item E: re-push runtime limits on disk-open (not persisted).
        self.admit_collection(name, coll.inner(), || {
            C::registry(self)
                .write()
                .insert(name.to_string(), coll.clone());
        });
        Ok(coll)
    }

    /// The `config.json` of the collection directory `path`: `Ok(None)`
    /// when there is none — the directory holds no collection. One that is
    /// there and cannot be read or parsed is a collection that cannot be
    /// opened: logged and remembered ([`Database::open_failed`]), and
    /// returned as the reason.
    fn config_of(
        &self,
        name: &str,
        path: &Path,
    ) -> std::result::Result<Option<CollectionConfig>, String> {
        #[cfg(test)]
        super::open_hooks::count(super::open_hooks::Counted::ConfigReads);
        let config_path = path.join("config.json");
        let data = match std::fs::read_to_string(&config_path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(self.unreadable_config(name, path, "read", &e)),
        };
        serde_json::from_str(&data)
            .map(Some)
            .map_err(|e| self.unreadable_config(name, path, "parsed", &e))
    }

    fn unreadable_config(
        &self,
        name: &str,
        path: &Path,
        how: &str,
        error: &dyn std::fmt::Display,
    ) -> String {
        let reason = format!("its config.json cannot be {how}: {error}");
        self.open_failed(name, path, &reason);
        reason
    }

    /// Logs, at error level, that the collection `name` in `dir` could not
    /// be opened, and remembers why for a later delete or create of the
    /// name. A failure already known for the same reason is not logged
    /// again: a getter retried in a loop does not fill the log.
    fn open_failed(&self, name: &str, dir: &Path, reason: &str) {
        if self.open_dirs.open_failed(dir, reason) {
            #[cfg(test)]
            super::open_hooks::count(super::open_hooks::Counted::FailuresLogged);
            tracing::error!(
                collection = name,
                path = %dir.display(),
                "collection on disk could not be opened: {reason}"
            );
        }
    }

    /// What a delete does with `name`, which no registry holds, under the
    /// name's lock: `Ok(Dropped::MovedAside)` when the name's directory
    /// held a collection that cannot be opened, or a create that did not
    /// finish, now moved aside; `Ok(Dropped::OpensNow)` when that
    /// collection opens now and is registered — the delete goes on and
    /// removes it.
    ///
    /// A delete answers from what the database has looked at. A directory
    /// without `config.json` holds no collection — a create stopped before
    /// it wrote it — and is moved aside whole
    /// ([`Database::free_interrupted_create`]). Another directory no open
    /// was tried on is not its to remove on a name alone, and the name is
    /// not found. One whose open failed is known to hold a
    /// collection this database cannot use: it is looked at again, since
    /// it may have been repaired or removed by hand in between, and, if it
    /// still cannot be opened, moved aside whole
    /// ([`Database::move_unopenable_aside`]). That is the way out that
    /// needs no hand on the files: the name is free again, and every byte
    /// is kept.
    ///
    /// # Errors
    ///
    /// `Error::CollectionNotFound` when no open of the name's directory
    /// failed, or the directory is gone or holds no collection any more;
    /// `Error::Storage` when the collection is behind a link and cannot be
    /// opened; the I/O error of a move that failed.
    pub(super) fn drop_unregistered(&self, name: &str) -> Result<Dropped> {
        let not_found = || Error::CollectionNotFound(name.to_string());
        let dir = self.collection_dir(name)?;
        if self.free_interrupted_create(name, &dir)? {
            return Ok(Dropped::MovedAside);
        }
        if self.open_dirs.failure(&dir).is_none() {
            return Err(not_found());
        }
        match self.open_any_from_disk(name) {
            OnDisk::Opened => Ok(Dropped::OpensNow),
            OnDisk::Unopenable(reason) => {
                self.move_unopenable_aside(name, &dir, &reason)?;
                Ok(Dropped::MovedAside)
            }
            OnDisk::Nothing | OnDisk::OpenAs(_) => Err(not_found()),
        }
    }

    /// Moves the directory `dir` of the collection `name`, which cannot be
    /// opened for `reason`, aside under a quarantine name beside it
    /// (`storage::quarantine::move_directory_aside`), and forgets the
    /// failure: the name is free.
    ///
    /// Only a directory of the data directory itself is moved. A link is
    /// not the database's to rename — what it leads to would stay where it
    /// is, under a name this database does not know — so the delete is
    /// refused and says why the collection is not open.
    fn move_unopenable_aside(&self, name: &str, dir: &Path, reason: &str) -> Result<()> {
        if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
            return Err(Error::Storage(format!(
                "collection '{name}' is behind a link and could not be opened ({reason}). \
                 Nothing was moved or deleted: repair the directory the link leads to, or \
                 remove the link"
            )));
        }
        let remembered = self.open_dirs.failure(dir);
        let moved = crate::storage::quarantine::move_directory_aside(dir)?;
        if let Some(remembered) = remembered {
            remembered.forget();
        }
        tracing::warn!(
            collection = name,
            moved = %moved.display(),
            "a collection that could not be opened was dropped: its directory is kept \
             under a quarantine name ({reason})"
        );
        Ok(())
    }

    /// Moves the directory `dir` of `name` aside when it holds a create that
    /// did not finish: a directory of the data directory itself — no link
    /// — without `config.json`, which a create writes last
    /// (`Collection::create_from_config`). Whatever the create wrote is
    /// kept, under a quarantine name beside it
    /// (`storage::quarantine::move_directory_aside`), and the name is free.
    /// `true` when it was one, now moved. For a caller that holds the
    /// name's lock and the directory's claim.
    ///
    /// # Errors
    ///
    /// The I/O error of a move that failed; `dir` is then where it was.
    fn move_interrupted_create_aside(&self, name: &str, dir: &Path) -> Result<bool> {
        let is_dir = std::fs::symlink_metadata(dir).is_ok_and(|found| found.is_dir());
        let config = std::fs::symlink_metadata(dir.join("config.json"));
        if !is_dir || !config.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(false);
        }
        let remembered = self.open_dirs.failure(dir);
        let moved = crate::storage::quarantine::move_directory_aside(dir)?;
        if let Some(remembered) = remembered {
            remembered.forget();
        }
        tracing::warn!(
            collection = name,
            moved = %moved.display(),
            "a directory without config.json — a create that did not finish — is kept \
             under a quarantine name; the name is free"
        );
        Ok(true)
    }

    /// [`Database::move_interrupted_create_aside`] for a create or a delete
    /// of `name`, which holds its lock and no claim of its directory `dir`:
    /// the directory is claimed for the name first, so one another name
    /// holds — a create of it in progress, under another spelling of one
    /// directory — is left alone.
    ///
    /// # Errors
    ///
    /// The I/O error of a directory that cannot be looked at, or of a move
    /// that failed.
    pub(super) fn free_interrupted_create(&self, name: &str, dir: &Path) -> Result<bool> {
        let claim = match self.open_dirs.claim(name, dir) {
            Ok(Ok(claim)) => claim,
            Ok(Err(_)) => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        let moved = self.move_interrupted_create_aside(name, dir);
        drop(claim);
        moved
    }

    /// The error of a create of `name` whose directory exists:
    /// `CollectionExists`, unless the directory holds a collection whose
    /// open failed and fails again now — then why.
    ///
    /// What was remembered of a failed open is not answered from: the
    /// directory is opened again, under the name's lock the create holds.
    /// A collection repaired in between opens, is registered, and the
    /// create answers as for any collection that exists.
    pub(super) fn taken_on_disk_error(&self, name: &str) -> Error {
        let exists = || Error::CollectionExists(name.to_string());
        let remembered = self
            .collection_dir(name)
            .ok()
            .and_then(|dir| self.open_dirs.failure(&dir));
        if remembered.is_none() {
            return exists();
        }
        match self.open_any_from_disk(name) {
            OnDisk::Unopenable(reason) => Error::Storage(format!(
                "collection '{name}' cannot be created: its directory holds a \
                 collection that could not be opened ({reason}). Nothing was \
                 changed: repair the directory, or drop the collection, which \
                 moves the directory aside and frees the name"
            )),
            OnDisk::Opened | OnDisk::Nothing | OnDisk::OpenAs(_) => exists(),
        }
    }
}

/// What [`Database::open_any_from_disk`] found in a name's directory.
#[derive(Debug)]
pub(super) enum OnDisk {
    /// No directory, or one that holds no `config.json` — a create that
    /// did not finish, moved aside.
    Nothing,
    /// The directory is open under this other name, which holds its claim.
    OpenAs(String),
    /// A collection that cannot be opened, and why: logged and remembered.
    Unopenable(String),
    /// A collection, now open and registered.
    Opened,
}

/// What [`Database::drop_unregistered`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dropped {
    /// The collection could not be opened; its directory is moved aside.
    MovedAside,
    /// The collection opens now, and is registered.
    OpensNow,
}
