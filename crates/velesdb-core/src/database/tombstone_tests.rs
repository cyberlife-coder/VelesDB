//! A delete whose directory cannot be renamed — Windows, with a file of it
//! open; a mount point — is committed inside the directory: `config.json`
//! becomes the tombstone (`dir_moves`). What is left under the name is no
//! collection to anyone, and goes with the next create of the name, or the
//! next open, once nothing holds it.

use std::path::Path;

use serde_json::json;

use super::dir_moves::TOMBSTONE;
use super::open_hooks::{fail_next, fail_no_more, Step};
use super::Database;
use crate::{DistanceMetric, Error, Point, VectorCollection};

fn create(db: &Database) -> crate::Result<()> {
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
}

fn row(id: u64) -> [Point; 1] {
    [Point::new(id, vec![1.0, 0.0], Some(json!({ "n": id })))]
}

/// The collection `v`, one row written, one flushed.
fn collection(db: &Database) -> VectorCollection {
    create(db).expect("test: create");
    let v = db.get_vector_collection("v").expect("test: v");
    v.upsert(row(1)).expect("test: row 1");
    v.flush_full().expect("test: flush");
    v.upsert(row(2)).expect("test: row 2");
    v
}

/// The entries of `dir`, by name.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("test: read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Refuses the next rename of a collection directory aside.
fn refuse_the_commit() {
    fail_next(Step::MoveAside);
}

/// Refuses the next removal of a deleted directory: its rename aside, and
/// the one tried once it is emptied.
fn refuse_the_removal() {
    fail_next(Step::MoveAside);
    fail_next(Step::MoveAside);
}

/// A database whose delete of `v` could move its directory at no point —
/// `kept` has its files open — and left it under the name.
fn left_in_place(dir: &Path) -> (Database, VectorCollection) {
    let db = Database::open(dir).expect("test: database");
    let kept = collection(&db);
    refuse_the_commit();
    refuse_the_removal();
    db.delete_collection("v").expect("committed in place");
    (db, kept)
}

fn assert_no_collection(db: &Database) {
    assert!(db.list_collections().is_empty());
    assert!(db.get_any_collection("v").is_none());
    db.load_collections().expect("test: load");
    assert!(db.list_collections().is_empty());
    let again = db.delete_collection("v").expect_err("deleted already");
    assert!(matches!(again, Error::CollectionNotFound(_)), "{again}");
}

/// The delete succeeds, the kept handle writes nothing, and no getter,
/// list, load or second delete finds a collection. What could be removed
/// is gone: everything on Unix, on Windows not the files `kept` has open.
#[test]
fn a_collection_deleted_in_place_is_no_collection() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, kept) = left_in_place(dir.path());

    let left = entries(&dir.path().join("v"));
    assert_eq!(left[0], TOMBSTONE);
    assert!(cfg!(windows) || left.len() == 1, "{left:?}");
    assert_no_collection(&db);
    let refused = kept.upsert(row(3)).expect_err("the collection is gone");
    assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
    assert_eq!(db.flush_all(), 0);
}

/// A create of the name while the files are held is refused, saying what
/// holds them and what to do; once they are let go it makes a new
/// collection, empty.
#[test]
fn a_create_removes_what_was_left_or_says_what_holds_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, kept) = left_in_place(dir.path());

    refuse_the_removal();
    let refused = create(&db).expect_err("its files are held");

    assert_eq!(refused.code(), "VELES-039", "{refused}");
    let said = refused.to_string();
    let left = dir.path().join("v").display().to_string();
    let causes = ["mount point", "permissions", "on Windows"];
    for part in [&*left, "deleted", "MoveAside"].iter().chain(&causes) {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_no_collection(&db);
    drop(kept);
    create(&db).expect("the name is free");
    assert_eq!(entries(dir.path()), ["v", "velesdb.lock"]);
    let v = db.get_vector_collection("v").expect("the new one");
    assert_eq!(v.len(), 0, "nothing of the old one");
    v.upsert(row(1)).expect("writable");
}

/// The next open removes what is left; one that cannot leaves it, loads
/// no collection from it, and serves the others.
#[test]
fn the_next_open_removes_what_was_left() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, kept) = left_in_place(dir.path());
    db.create_metadata_collection("other").expect("test: other");
    drop((db, kept));

    refuse_the_removal();
    let db = Database::open(dir.path()).expect("the open that cannot");
    assert_eq!(db.list_collections(), ["other"]);
    assert_eq!(entries(dir.path()), ["other", "v", "velesdb.lock"]);
    drop(db);

    let db = Database::open(dir.path()).expect("the next open");
    assert_eq!(db.list_collections(), ["other"]);
    assert_eq!(entries(dir.path()), ["other", "velesdb.lock"]);
}

/// `config.json` beside the tombstone: whoever put it back means the
/// collection to live. It is opened, whole, by every open, and the next
/// delete of it is a delete like any other.
#[test]
fn a_directory_with_both_files_is_a_collection() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    drop((collection(&db), db));
    std::fs::write(dir.path().join("v").join(TOMBSTONE), b"{}").expect("test: stale");

    for _ in 0..2 {
        let db = Database::open(dir.path()).expect("test: open");
        let v = db.get_vector_collection("v").expect("a collection");
        assert_eq!(v.len(), 2);
        let refused = create(&db).expect_err("the name is taken");
        assert!(matches!(refused, Error::CollectionExists(_)), "{refused}");
    }

    let db = Database::open(dir.path()).expect("test: open");
    refuse_the_commit();
    refuse_the_removal();
    db.delete_collection("v").expect("deleted in place");
    assert_no_collection(&db);
}

/// Nothing is removed until the rename that committed the delete is on
/// disk: with the rename undone by a power cut and files removed, the
/// collection would be found again, part of it.
#[cfg(unix)] // only there is a directory synced
#[test]
fn nothing_is_removed_before_the_delete_is_on_disk() {
    use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};
    for in_place in [false, true] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open(dir.path()).expect("test: database");
        drop(collection(&db));
        let before = entries(&dir.path().join("v")).len();
        if in_place {
            refuse_the_commit();
        }

        let unsynced = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        db.delete_collection("v").expect("committed");
        drop(unsynced);

        assert_no_collection(&db);
        let left: Vec<String> = entries(dir.path())
            .into_iter()
            .filter(|name| name != "velesdb.lock")
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(entries(&dir.path().join(&left[0])).len(), before);

        let unsynced = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        drop(db);
        let db = Database::open(dir.path()).expect("an open that cannot sync");
        drop(unsynced);
        assert_no_collection(&db);
        assert_eq!(entries(&dir.path().join(&left[0])).len(), before);
        drop(db);
        let db = Database::open(dir.path()).expect("the next open");
        assert_eq!(entries(dir.path()), ["velesdb.lock"]);
        create(&db).expect("the name is free");
    }
}

/// A collection directory that is a link is deleted in place behind it,
/// and what is left goes with the link.
#[cfg(unix)]
#[test]
fn a_collection_behind_a_link_is_deleted_in_place() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    drop((collection(&db), db));
    let target = elsewhere.path().join("v");
    std::fs::rename(dir.path().join("v"), &target).expect("test: put elsewhere");
    std::os::unix::fs::symlink(&target, dir.path().join("v")).expect("test: link");
    let db = Database::open(dir.path()).expect("test: open");
    assert_eq!(db.list_collections(), ["v"]);

    refuse_the_commit();
    refuse_the_removal();
    db.delete_collection("v").expect("the delete");

    assert_eq!(entries(&target), [TOMBSTONE]);
    assert_no_collection(&db);
    create(&db).expect("the name is free");
    assert!(!target.exists(), "what the link led to is removed");
    fail_no_more();
}

/// The files of a collection deleted in place are not touched before its
/// tombstone is on disk: a power cut after a removal, and before the rename
/// that says it is deleted, would find a collection without its files.
#[cfg(unix)]
#[test]
fn nothing_is_removed_before_the_tombstone_is_synced() {
    use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    drop(collection(&db));
    refuse_the_commit();
    {
        // The delete's own sync fails: it leaves the files where they are.
        let _unsynced = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        db.delete_collection("v").expect("committed in place");
    }
    let left = entries(&dir.path().join("v"));
    assert!(left.len() > 1, "the files are there: {left:?}");

    let _unsynced = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    let refused = create(&db).expect_err("the tombstone is not on disk");

    assert_eq!(refused.code(), "VELES-039", "{refused}");
    assert!(
        refused.to_string().contains("ParentDirectorySync"),
        "{refused}"
    );
    assert_eq!(entries(&dir.path().join("v")), left, "nothing removed");
    create(&db).expect("the next create syncs it, and removes the files");
}
