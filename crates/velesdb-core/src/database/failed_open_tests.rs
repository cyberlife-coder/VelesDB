//! A collection on disk that cannot be opened: what a getter, a create and
//! a delete of its name answer, and what a delete does with its directory.
//!
//! It is in no registry, so a query finds no such collection. Its name is
//! not free either: a create is refused with the reason the open failed.
//! A delete — `DROP COLLECTION` — is the way out that needs no hand on the
//! files: it moves the directory aside whole, under a quarantine name, and
//! the name is free again. Before either answers from what was remembered
//! of the directory it looks at it again: a directory repaired since is a
//! collection like any other, and one that is gone is forgotten.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::open_hooks::{counted, reset_counts, Counted};
use super::Database;
use crate::distance::DistanceMetric;
use crate::error::Error;
use crate::velesql::{DdlStatement, DropCollectionStatement, Query};

/// What the tests keep in a collection's directory to find again where
/// the directory went.
const KEPT: &[u8] = b"bytes of the collection";

/// Makes the collection in the directory `collection` one that cannot be
/// opened: its payload log is a directory. A file `kept.bin` is written
/// beside it, to be found again wherever the directory goes.
pub(super) fn break_the_collection(collection: &Path) {
    let log = collection.join("payloads.log");
    std::fs::remove_file(&log).expect("test: remove the payload log");
    std::fs::create_dir(&log).expect("test: a directory in its place");
    std::fs::write(collection.join("kept.bin"), KEPT).expect("test: write");
}

/// Undoes [`break_the_collection`]: the next open makes a new payload log.
fn repair_the_collection(collection: &Path) {
    std::fs::remove_dir(collection.join("payloads.log")).expect("test: repair");
}

/// A data directory whose collection `c` cannot be opened, and the
/// database opened over it.
fn database_with_c_unopenable() -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("c", 2, DistanceMetric::Cosine)
        .expect("test: collection");
    drop(db);
    break_the_collection(&dir.path().join("c"));
    let db = Database::open(dir.path()).expect("the database opens without the collection");
    assert!(db.get_any_collection("c").is_none(), "test: not open");
    (dir, db)
}

/// The directories beside the collection `name` that a delete moved it to.
fn moved_aside(data: &Path, name: &str) -> Vec<PathBuf> {
    let prefix = format!("{name}.unreadable-");
    std::fs::read_dir(data)
        .expect("test: read dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|found| found.to_string_lossy().starts_with(&prefix))
        })
        .collect()
}

fn create_c(db: &Database) -> crate::Result<()> {
    db.create_vector_collection("c", 2, DistanceMetric::Cosine)
}

#[test]
fn a_delete_moves_a_collection_that_cannot_be_opened_aside_and_frees_its_name() {
    let (dir, db) = database_with_c_unopenable();

    db.delete_collection("c")
        .expect("a collection that cannot be opened is dropped: its directory is moved aside");

    assert!(
        !dir.path().join("c").exists(),
        "the directory is no longer under the collection's name"
    );
    let moved = moved_aside(dir.path(), "c");
    assert_eq!(moved.len(), 1, "it is under one quarantine name: {moved:?}");
    assert_eq!(
        std::fs::read(moved[0].join("kept.bin")).expect("the file went with it"),
        KEPT,
        "whole: every byte of the collection is kept"
    );
    assert!(moved[0].join("config.json").exists());
    create_c(&db).expect("the name is free");
    assert_eq!(db.list_collections(), vec!["c".to_string()]);
    drop(db);
    let reopened = Database::open(dir.path()).expect("test: reopen");
    assert_eq!(
        reopened.list_collections(),
        vec!["c".to_string()],
        "and a directory moved aside is no collection at the next start"
    );
}

#[test]
fn drop_collection_if_exists_drops_a_collection_that_cannot_be_opened() {
    let (dir, db) = database_with_c_unopenable();
    let drop_c = Query::new_ddl(DdlStatement::DropCollection(DropCollectionStatement {
        name: "c".to_string(),
        if_exists: true,
    }));

    let dropped = db.execute_query(&drop_c, &std::collections::HashMap::new());

    assert!(
        dropped.is_ok(),
        "DROP COLLECTION IF EXISTS of a collection that cannot be opened succeeds: {:?}",
        dropped.err()
    );
    assert!(!dir.path().join("c").exists());
    assert_eq!(moved_aside(dir.path(), "c").len(), 1);
}

#[test]
fn a_create_over_a_collection_that_cannot_be_opened_is_refused_with_the_reason() {
    let (dir, db) = database_with_c_unopenable();

    let created = create_c(&db);

    assert!(
        matches!(&created, Err(e) if e.code() == "VELES-039" && e.to_string().contains("could not be opened")),
        "the name is not free, and the error says why its collection is not open: {created:?}"
    );
    assert_eq!(
        std::fs::read(dir.path().join("c").join("kept.bin")).expect("the file is left"),
        KEPT
    );
    assert!(moved_aside(dir.path(), "c").is_empty(), "nothing is moved");
}

/// What was remembered of a failed open is not the answer once the
/// directory changed: a create looks again, finds a collection that opens,
/// and answers as for any collection that exists.
#[test]
fn a_create_finds_a_collection_repaired_since_its_open_failed() {
    let (dir, db) = database_with_c_unopenable();
    repair_the_collection(&dir.path().join("c"));

    let created = create_c(&db);

    assert!(
        matches!(&created, Err(Error::CollectionExists(_))),
        "the collection opens now: its name is taken by a collection that exists: {created:?}"
    );
    assert!(
        db.get_vector_collection("c").is_some(),
        "and it is open, without a restart"
    );
}

/// A delete looks again too: a collection repaired since its open failed
/// is a collection like any other, and is deleted, not moved aside.
#[test]
fn a_delete_removes_a_collection_repaired_since_its_open_failed() {
    let (dir, db) = database_with_c_unopenable();
    repair_the_collection(&dir.path().join("c"));

    db.delete_collection("c")
        .expect("it opens now, and is deleted");

    assert!(!dir.path().join("c").exists());
    assert!(moved_aside(dir.path(), "c").is_empty(), "nothing is kept");
    assert!(db.list_collections().is_empty());
}

/// A directory removed by hand since its open failed is no collection: the
/// failure is forgotten, a delete finds nothing and a create makes one.
#[test]
fn a_directory_removed_since_its_open_failed_is_forgotten() {
    let (dir, db) = database_with_c_unopenable();
    std::fs::remove_dir_all(dir.path().join("c")).expect("test: remove by hand");

    let deleted = db.delete_collection("c");

    assert!(
        matches!(&deleted, Err(Error::CollectionNotFound(_))),
        "{deleted:?}"
    );
    create_c(&db).expect("the name is free");
}

/// A delete does not depend on whether something asked for the collection
/// before: a directory put there while the database runs, whose `config.json`
/// opens as no collection, is moved aside like one found at the start. (One
/// without `config.json` is not the database's, and the delete is refused
/// naming it: `whole_create_tests`.)
#[test]
fn a_delete_moves_aside_a_directory_nothing_has_asked_for_that_cannot_be_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let stray = dir.path().join("notes");
    std::fs::create_dir(&stray).expect("test: a directory copied in");
    std::fs::write(stray.join("config.json"), b"{}").expect("test: write");
    std::fs::write(stray.join("kept.bin"), KEPT).expect("test: write");

    db.delete_collection("notes").expect("moved aside");

    assert!(!stray.exists());
    let entries = std::fs::read_dir(dir.path()).expect("test: list");
    let aside = entries.map(|entry| entry.expect("test: entry").path());
    let kept: Vec<_> = aside.map(|path| path.join("kept.bin")).collect();
    let kept = kept.iter().find(|path| path.exists()).expect("kept whole");
    assert_eq!(std::fs::read(kept).expect("test: read"), KEPT);
}

/// A collection of the data directory that nothing has asked for is deleted by
/// its name, and by a statement that would pass over a missing one.
#[test]
fn a_collection_nothing_has_asked_for_is_deleted_by_its_name() {
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let deletes: [fn(&Database); 2] = [
        |db| db.delete_collection("c").expect("deleted"),
        |db| {
            let drop = Query::new_ddl(DdlStatement::DropCollection(DropCollectionStatement {
                name: "c".to_string(),
                if_exists: true,
            }));
            let dropped = db.execute_query(&drop, &std::collections::HashMap::new());
            dropped.expect("dropped");
        },
    ];
    for (i, delete) in deletes.iter().enumerate() {
        let made_in = elsewhere.path().join(i.to_string());
        let made = Database::open(&made_in).expect("test: database");
        create_c(&made).expect("test: collection");
        drop(made);
        let put = dir.path().join("c");
        std::fs::rename(made_in.join("c"), &put).expect("test: moved in");

        delete(&db);

        assert!(!put.exists(), "{i}");
    }
}

/// The failure is logged when it is found, and not again for the same
/// reason: a getter retried in a loop does not fill the log.
#[test]
fn a_failed_open_is_logged_once_however_often_the_name_is_asked_for() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create_c(&db).expect("test: collection");
    drop(db);
    break_the_collection(&dir.path().join("c"));
    reset_counts();

    let db = Database::open(dir.path()).expect("the database opens without the collection");
    for _ in 0..3 {
        assert!(db.get_any_collection("c").is_none());
    }

    assert_eq!(
        counted(Counted::FailuresLogged),
        1,
        "one error for one failure, at the start-up load"
    );
}

/// A `config.json` that cannot be parsed is a collection that cannot be
/// opened, like any other: remembered, refused to a create with the
/// reason, and dropped by a delete — on the start-up path.
#[test]
fn a_collection_whose_config_cannot_be_parsed_at_start_up_is_dropped_by_a_delete() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create_c(&db).expect("test: collection");
    drop(db);
    std::fs::write(dir.path().join("c").join("config.json"), b"{ not json").expect("test: write");
    reset_counts();
    let db = Database::open(dir.path()).expect("the database opens without the collection");
    assert_eq!(counted(Counted::FailuresLogged), 1, "logged as an error");

    let created = create_c(&db);
    assert!(
        matches!(&created, Err(e) if e.code() == "VELES-039" && e.to_string().contains("config.json")),
        "{created:?}"
    );
    db.delete_collection("c").expect("dropped: moved aside");

    let moved = moved_aside(dir.path(), "c");
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(
        std::fs::read(moved[0].join("config.json")).expect("kept"),
        b"{ not json"
    );
    create_c(&db).expect("the name is free");
}

/// The same on the lazy path: a collection directory put in the data
/// directory while the database runs, whose `config.json` cannot be
/// parsed, is found by the first getter of its name.
#[test]
fn a_collection_whose_config_cannot_be_parsed_on_the_lazy_path_is_dropped_by_a_delete() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let put_in = dir.path().join("c");
    std::fs::create_dir(&put_in).expect("test: directory");
    std::fs::write(put_in.join("config.json"), b"{ not json").expect("test: write");
    reset_counts();

    assert!(db.get_any_collection("c").is_none());
    assert!(db.get_vector_collection("c").is_none());

    assert_eq!(
        counted(Counted::FailuresLogged),
        1,
        "logged as an error, once"
    );
    let created = create_c(&db);
    assert!(
        matches!(&created, Err(e) if e.code() == "VELES-039" && e.to_string().contains("config.json")),
        "{created:?}"
    );
    db.delete_collection("c").expect("dropped: moved aside");
    assert!(!put_in.exists());
    assert_eq!(moved_aside(dir.path(), "c").len(), 1);
}

/// A collection that cannot be opened and is behind a link is not moved:
/// the link is not the database's to rename, and what it leads to would
/// stay where it is. The delete is refused and says why.
#[cfg(unix)]
#[test]
fn a_delete_refuses_a_collection_behind_a_link_that_cannot_be_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create_c(&db).expect("test: collection");
    drop(db);
    let target = elsewhere.path().join("c-data");
    std::fs::rename(dir.path().join("c"), &target).expect("test: move");
    std::os::unix::fs::symlink(&target, dir.path().join("c")).expect("test: link");
    break_the_collection(&target);
    let db = Database::open(dir.path()).expect("test: database");

    let deleted = db.delete_collection("c");

    assert!(
        matches!(&deleted, Err(e) if e.code() == "VELES-039" && e.to_string().contains("is a link")),
        "{deleted:?}"
    );
    assert_eq!(std::fs::read(target.join("kept.bin")).expect("left"), KEPT);
    assert!(dir.path().join("c").exists(), "the link is left");
}

/// A directory whose config.json the start-up load cannot read takes the
/// name: a create of it is refused, saying by what and why (VELES-039).
#[test]
fn test_create_collection_rejects_existing_on_disk_dir_not_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let coll_dir = dir.path().join("orphaned");
    std::fs::create_dir_all(&coll_dir).unwrap();
    // A corrupted collection, which the start-up load cannot open.
    std::fs::write(coll_dir.join("config.json"), "{invalid json").unwrap();

    let db = Database::open(dir.path()).unwrap();
    let result = db.create_collection("orphaned", 8, DistanceMetric::Cosine);
    // The name is taken, and the refusal says by what: a collection that
    // could not be opened (VELES-039), and why.
    assert!(
        matches!(&result, Err(e @ Error::CollectionUnopenable { .. }) if e.to_string().contains("config.json")),
        "{result:?}"
    );
}
