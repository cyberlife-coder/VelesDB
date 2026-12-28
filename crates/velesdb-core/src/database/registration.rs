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
//! # A create is whole, and directories that are not the database's
//!
//! A create builds its collection in a staging directory of its own and
//! renames it onto the name once its `config.json`, the last file it
//! writes, is durable ([`Reservation`], `dir_moves`): a crash at any point
//! leaves the whole collection under the name, or nothing, and the
//! database's open removes the staging directory. A create that fails
//! removes its staging directory and all it wrote. A directory under a
//! collection's name without `config.json` was therefore not made by the
//! database — another program's state kept in the data directory — and is
//! left as it is: no open lists or moves it, and a create or a delete of
//! its name is refused, naming it ([`is_foreign`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::collection::{
    Collection, CollectionConfig, GraphCollection, MetadataCollection, VectorCollection,
};
use crate::index::dir_life::Found;
use crate::index::wal_appender::in_claimed_dir;
use crate::storage::presence::present;
use crate::{CollectionType, Error, Result};

use super::name_locks::NameLock;
use super::open_dirs::{DirClaim, Unopened};
use super::Database;

/// One of the three kinds of collection, each with its own registry.
pub(super) trait Kind: Clone + Sized {
    fn registry(db: &Database) -> &parking_lot::RwLock<HashMap<String, Self>>;
    fn inner(&self) -> &Collection;
    /// Whether a collection whose `config.json` is `config` is of this
    /// kind.
    fn stored_as(config: &CollectionConfig) -> bool;
    fn over(inner: Collection) -> Self;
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
    fn over(inner: Collection) -> Self {
        Self { inner }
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
    fn over(inner: Collection) -> Self {
        Self { inner }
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
    fn over(inner: Collection) -> Self {
        Self { inner }
    }
}

/// A name reserved for a create: its lock, held; its place under the cap
/// on the number of collections (`Database::creating`); and, once
/// [`directory`](Self::directory) made it, the create's staging directory,
/// with the collection's directory in it claimed for the name.
///
/// Dropped before the collection is published — the create failed — it
/// gives all three back, and removes the staging directory with all the
/// create wrote in it. One it cannot remove is the database's own
/// leftover, under a name no collection has, and the next open removes it
/// (`dir_moves::sweep`).
pub(super) struct Reservation<'a> {
    db: &'a Database,
    lock: NameLock<'a>,
    counted: bool,
    staged: Option<Staged<'a>>,
}

/// A create's staging directory, and the claim of the collection's
/// directory in it — the claim goes with the directory onto the name.
struct Staged<'a> {
    staging: PathBuf,
    /// The collection's directory in `staging`.
    built_in: PathBuf,
    claim: DirClaim<'a>,
}

impl<'a> Reservation<'a> {
    /// A reservation of the name `lock` holds, counted in `creating` by
    /// the caller.
    pub(super) fn counted(db: &'a Database, lock: NameLock<'a>) -> Self {
        Self {
            db,
            lock,
            counted: true,
            staged: None,
        }
    }

    pub(super) fn name(&self) -> &'a str {
        self.lock.name()
    }

    /// Makes the create's staging directory, `.creating-<unix ms>-<n>` in
    /// the data directory (`dir_moves::make_staging`), and the
    /// collection's directory in it, claimed for the name in one step
    /// (`OpenDirs::make_and_claim`); returns the latter, where the create
    /// builds the collection. Nothing is under the name until the create
    /// publishes it ([`Database::register_created`]).
    ///
    /// # Errors
    ///
    /// The I/O error when a directory cannot be made; what was made is
    /// removed.
    pub(super) fn directory(&mut self) -> Result<PathBuf> {
        let name = self.name();
        let staging = super::dir_moves::make_staging(&self.db.data_dir)?;
        let made = Database::dir_in(&staging, name).and_then(|built_in| {
            let claim = self.db.open_dirs.make_and_claim(name, &built_in)?;
            Ok((built_in, claim))
        });
        let (built_in, claim) = made.inspect_err(|_| super::dir_moves::remove_or_log(&staging))?;
        self.staged = Some(Staged {
            staging,
            built_in: built_in.clone(),
            claim,
        });
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::DirectoryMade);
        Ok(built_in)
    }

    /// Puts the collection `built` in the staging directory onto the name,
    /// whole, and opens it there; returns it with its directory's claim.
    ///
    /// `built` is closed and the life of its directory ended
    /// (`wal_appender::forget_dir`): nothing of it writes in the staging
    /// directory any more. The directory's entries are synced, and it is
    /// renamed onto the name in one step under the lock of the claims
    /// (`OpenDirs::move_claimed`): something that took the name's place in
    /// the meantime is never replaced, unless an empty directory. The life of
    /// what was there before ends with that step (`forget_dir_after`). The
    /// staging directory, empty, is removed, and the collection opened
    /// from its place.
    ///
    /// # Errors
    ///
    /// `Error::CollectionExists` when something is at the name's path; the
    /// I/O error of the sync or of the rename — the staging directory is
    /// then removed, and nothing is under the name. The error of the
    /// open: the collection is whole under its name, and remembered as
    /// one that cannot be opened ([`Database::open_failed`]).
    fn publish<C: Kind>(&mut self, built: C) -> Result<(C, DirClaim<'a>)> {
        let (db, name) = (self.db, self.name());
        let target = db.collection_dir(name)?;
        let Some(Staged {
            staging,
            built_in,
            mut claim,
        }) = self.staged.take()
        else {
            return Err(Error::Internal(format!(
                "the create of '{name}' published before it made its directory"
            )));
        };
        drop(built);
        crate::index::wal_appender::forget_dir(&built_in);
        // A handle may be kept on a collection that was there, in a directory
        // removed or moved since: it writes by the same paths.
        let published =
            crate::index::wal_appender::forget_dir_after(&target, Some(&db.open), || {
                rename_onto(db, &mut claim, &built_in, &target)
            });
        if let Err(error) = published {
            super::dir_moves::remove_or_log(&staging);
            return Err(if std::fs::symlink_metadata(&target).is_ok() {
                Error::CollectionExists(name.to_string())
            } else {
                error
            });
        }
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Published);
        super::dir_moves::remove_or_log(&staging);
        let opened = Collection::open_for(target.clone(), Some(&db.open));
        let coll = opened.map_err(|error| {
            db.open_failed(name, &target, &Unopened::from(&error));
            error.of_collection(name)
        })?;
        Ok((C::over(coll), claim))
    }

    /// Runs `insert`, which puts the collection in its registry, and
    /// passes the reservation's place under the cap to the registry entry
    /// in the same step, under `creating`: a create that counts in between
    /// counts the collection once. The directory stays claimed.
    fn register(&mut self, claim: DirClaim<'a>, insert: impl FnOnce()) {
        let mut creating = self.db.creating.lock();
        insert();
        *creating -= 1;
        drop(creating);
        self.counted = false;
        claim.keep();
    }
}

/// Makes the entries of `built_in` — the collection's directory in the
/// staging directory, `config.json` among them — durable, then renames it
/// onto `target`, claimed by `claim`, and syncs the data directory (a
/// failed sync of it is logged: the rename stands).
fn rename_onto(
    db: &Database,
    claim: &mut DirClaim<'_>,
    built_in: &Path,
    target: &Path,
) -> std::io::Result<()> {
    crate::storage::atomic_write::sync_parent_directory(&built_in.join("config.json"))?;
    #[cfg(test)]
    super::open_hooks::reached(super::open_hooks::At::Built);
    db.open_dirs.move_claimed(claim, built_in, target)?;
    super::dir_moves::synced(target);
    Ok(())
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(Staged {
            staging,
            built_in,
            claim,
        }) = self.staged.take()
        {
            // Under the claim: no other name claims it meanwhile. What the
            // create opened in it is let go first.
            crate::index::wal_appender::forget_dir(&built_in);
            super::dir_moves::remove_or_log(&staging);
            drop(claim);
        }
        if self.counted {
            *self.db.creating.lock() -= 1;
        }
    }
}

impl Database {
    /// Publishes the collection `built` under `reserved` — renamed onto
    /// its name, whole, and opened there ([`Reservation::publish`]) —
    /// registers it, releases the name, then tells the observer and moves
    /// the schema version.
    ///
    /// The observer is called, and the schema version moved, after the
    /// name's lock is released: the collection is in its registry by then,
    /// and an observer that calls back into the database does not find the
    /// name locked. A getter can therefore see the collection before the
    /// observer hears of it.
    ///
    /// # Errors
    ///
    /// The errors of [`Reservation::publish`]: nothing is registered.
    pub(super) fn register_created<C: Kind>(
        &self,
        mut reserved: Reservation<'_>,
        built: C,
        kind: impl FnOnce() -> CollectionType,
    ) -> Result<()> {
        let name = reserved.name();
        let (coll, claim) = reserved.publish(built)?;
        // Parity item E: thread the live LimitsConfig caps and guard-rails
        // into the collection as it is shared, so direct Collection::upsert /
        // search paths (used by every SDK/REST handler) enforce them.
        self.admit_collection(name, coll.inner(), || {
            reserved.register(claim, || {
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
        Ok(())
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
            Err(e) => {
                let reason = format!("its directory cannot be looked at: {e}");
                return OnDisk::Unopenable(Unopened::Damaged(reason));
            }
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
                return OnDisk::Nothing;
            }
            Err(why) => return OnDisk::Unopenable(why),
        };
        match self.open_as_stored(name, path, &config) {
            Ok(()) => OnDisk::Opened,
            Err(why) => OnDisk::Unopenable(why),
        }
    }

    fn open_as_stored(
        &self,
        name: &str,
        path: &Path,
        config: &CollectionConfig,
    ) -> std::result::Result<(), Unopened> {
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

    /// Opens the collection of kind `C` in `path` and registers it under
    /// `name`; a failure is logged, remembered and returned.
    ///
    /// The database holds `velesdb.lock`, and no handle on the directory, whose
    /// life ends first (`index::dir_life`): a handle opened by the path, or
    /// kept from a database closed since, writes nothing more.
    fn open_and_admit<C: Kind>(&self, name: &str, path: &Path) -> std::result::Result<C, Unopened> {
        let owner = Some(&self.open);
        let opened = crate::index::wal_appender::forget_dir_after(path, owner, || Ok(()))
            .and_then(|()| Collection::open_for(path.to_path_buf(), owner));
        let coll = opened.map_err(|error| {
            let why = Unopened::from(&error);
            self.open_failed(name, path, &why);
            why
        })?;
        let coll = C::over(coll);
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
    ) -> std::result::Result<Option<CollectionConfig>, Unopened> {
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
    ) -> Unopened {
        let why = if self.is_held_elsewhere(path) {
            Unopened::InUse
        } else {
            Unopened::Damaged(format!("its config.json cannot be {how}: {error}"))
        };
        self.open_failed(name, path, &why);
        why
    }

    /// Whether a collection is open in the directory `dir`, which this
    /// database has not open, in another process or another database. A handle
    /// this process opened by the path loses it, as in an open.
    ///
    /// The directory is claimed to know, and given back: Windows does not
    /// rename one with a file open. One that takes no lock file is not held.
    fn is_held_elsewhere(&self, dir: &Path) -> bool {
        let owner = Some(&self.open);
        let claimed = crate::index::wal_appender::forget_dir_after(dir, owner, || Ok(()))
            .and_then(|()| in_claimed_dir(dir, Found::Collection, owner, |_| Ok(())));
        matches!(claimed, Err(Error::CollectionInUse(_)))
    }

    /// Logs, at error level, that the collection `name` in `dir` could not
    /// be opened, and remembers why for a later delete or create of the
    /// name. A failure already known for the same reason is not logged
    /// again: a getter retried in a loop does not fill the log.
    fn open_failed(&self, name: &str, dir: &Path, why: &Unopened) {
        if !self.open_dirs.open_failed(dir, why) {
            return;
        }
        #[cfg(test)]
        super::open_hooks::count(super::open_hooks::Counted::FailuresLogged);
        let path = dir.display();
        match why {
            Unopened::InUse => tracing::warn!(
                collection = name, %path,
                "not opened: another process, or another database, has it open"
            ),
            Unopened::Damaged(reason) => tracing::error!(
                collection = name, %path,
                "collection on disk could not be opened: {reason}"
            ),
        }
    }

    /// Why the collection `name`, which no getter gave, is missing:
    /// [`Error::CollectionInUse`] when it is on disk and another process, or
    /// another database of this one, has it open; else
    /// [`Error::CollectionNotFound`]. A collection that could not be opened for
    /// what is in its files is not found, as the log says.
    ///
    /// The getters answer `None` for both. One that was in use at the last look
    /// is looked at again, and is in use for this answer even when it opens now:
    /// the getter asked before this has not seen it, the next one will.
    #[must_use]
    pub fn missing_collection(&self, name: &str) -> Error {
        let dir = self.collection_dir(name);
        if !dir.is_ok_and(|dir| self.open_dirs.is_in_use(&dir)) {
            return Error::CollectionNotFound(name.to_string());
        }
        let _looking = self.names.lock(name);
        if !self.collection_exists_in_registry(name) {
            self.open_any_from_disk(name);
        }
        Error::CollectionInUse(name.to_string())
    }

    /// The collections of the data directory, by name, that another process or
    /// another database of this one has open now. The others are open here, or
    /// cannot be opened at all.
    ///
    /// # Errors
    ///
    /// Returns an error if the data directory cannot be read.
    pub fn collections_in_use(&self) -> Result<Vec<String>> {
        let names = self.collection_names_on_disk()?;
        let in_use = |name: &String| {
            let _looking = self.names.lock(name);
            !self.collection_exists_in_registry(name)
                && matches!(
                    self.open_any_from_disk(name),
                    OnDisk::Unopenable(Unopened::InUse)
                )
        };
        Ok(names.into_iter().filter(in_use).collect())
    }

    /// What a delete does with `name`, which no registry holds, under the
    /// name's lock: `Ok(Dropped::MovedAside)` when the name's directory
    /// held a collection that cannot be opened, now moved aside;
    /// `Ok(Dropped::OpensNow)` when that collection opens now and is
    /// registered — the delete goes on and removes it.
    ///
    /// A delete answers from what the database has looked at. A directory
    /// without `config.json` is not the database's, and the delete is
    /// refused, naming it ([`is_foreign`]). Another directory no open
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
    /// failed, or the directory is gone or holds no collection any more, or
    /// is what a delete left of one (`dir_moves::is_deleted`);
    /// `Error::CollectionInUse` when the collection is open in another process
    /// or another database: nothing is moved;
    /// `Error::CollectionUnopenable` when the collection is behind a link
    /// and cannot be opened, or the directory is not the database's; the
    /// I/O error of a move that failed.
    pub(super) fn drop_unregistered(&self, name: &str) -> Result<Dropped> {
        let not_found = || Error::CollectionNotFound(name.to_string());
        let dir = self.collection_dir(name)?;
        if is_foreign(&dir)? {
            return Err(Error::delete_of_foreign(name, &dir));
        }
        if self.open_dirs.failure(&dir).is_none() {
            return Err(not_found());
        }
        match self.open_any_from_disk(name) {
            OnDisk::Opened => Ok(Dropped::OpensNow),
            OnDisk::Unopenable(why) => {
                self.move_unopenable_aside(name, &dir, why)?;
                Ok(Dropped::MovedAside)
            }
            OnDisk::Nothing | OnDisk::OpenAs(_) => Err(not_found()),
        }
    }

    /// Moves the directory `dir` of the collection `name`, which cannot be
    /// opened for what `why` says, aside under a quarantine name beside it
    /// (`storage::quarantine::move_directory_aside`), and forgets the
    /// failure: the name is free.
    ///
    /// Only a directory of the data directory itself is moved. A link is
    /// not the database's to rename — what it leads to would stay where it
    /// is, under a name this database does not know — so the delete is
    /// refused and says why the collection is not open. Nor is one that a
    /// handle has open, which goes on writing in it whatever it is called:
    /// it was opened before the damage.
    fn move_unopenable_aside(&self, name: &str, dir: &Path, why: Unopened) -> Result<()> {
        let reason = match why {
            Unopened::InUse => return Err(Error::CollectionInUse(name.to_string())),
            Unopened::Damaged(reason) => reason,
        };
        if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
            return Err(Error::delete_of_unopenable_link(name, &reason));
        }
        if self.is_held_elsewhere(dir) {
            return Err(Error::CollectionInUse(name.to_string()));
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

    /// Why a create of `name` is refused, something being at the path of
    /// its directory `dir`: a directory that is not the database's — no
    /// `config.json` ([`is_foreign`]) — refuses it naming it; a collection
    /// refuses it ([`Self::taken_on_disk_error`]).
    pub(super) fn create_refusal(&self, name: &str, dir: &Path) -> Error {
        match is_foreign(dir) {
            Ok(true) => Error::create_over_foreign(name, dir),
            Ok(false) => self.taken_on_disk_error(name),
            Err(error) => error.into(),
        }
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
            OnDisk::Unopenable(Unopened::InUse) => Error::CollectionInUse(name.to_string()),
            OnDisk::Unopenable(Unopened::Damaged(reason)) => {
                Error::create_over_unopenable(name, &reason)
            }
            OnDisk::Opened | OnDisk::Nothing | OnDisk::OpenAs(_) => exists(),
        }
    }
}

/// What [`Database::open_any_from_disk`] found in a name's directory.
#[derive(Debug)]
pub(super) enum OnDisk {
    /// No directory, or one that holds no `config.json`: a directory that
    /// is not the database's, left as it is.
    Nothing,
    /// The directory is open under this other name, which holds its claim.
    OpenAs(String),
    /// A collection that cannot be opened, and why: logged and remembered.
    Unopenable(Unopened),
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

/// Whether something without `config.json` is at the path of a name's
/// directory `dir`: a directory, a link to one, a file. The database did
/// not make it — a create renames a collection onto its name whole — so
/// it is no collection and not the database's to move or remove. Nothing
/// at `dir`, or a collection — a directory holding `config.json`, or a
/// link to one — is not, nor is what a delete left of one
/// (`dir_moves::is_deleted`).
///
/// # Errors
///
/// The I/O error of a path that cannot be looked at.
fn is_foreign(dir: &Path) -> std::io::Result<bool> {
    if present(std::fs::symlink_metadata(dir))?.is_none() {
        return Ok(false);
    }
    let leads_to_a_directory = present(std::fs::metadata(dir))?.is_some_and(|m| m.is_dir());
    Ok(!leads_to_a_directory
        || (present(std::fs::symlink_metadata(dir.join("config.json")))?.is_none()
            && !super::dir_moves::is_deleted(dir)?))
}
