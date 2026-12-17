//! A directory of the data directory without `config.json` is a create
//! that did not finish: `config.json` is what a create writes last. Its
//! name is free — the database's open, a create and a delete of the name
//! move it aside whole, under a quarantine name — and a create that fails
//! removes what it wrote, so it leaves no such directory behind.

use std::path::{Path, PathBuf};

use super::open_hooks::{run_once_at, At};
use super::Database;
use crate::distance::DistanceMetric;

/// What a create that stopped after its storage files and before its
/// `config.json` leaves: the directory of `name`, with a vector WAL.
fn interrupted_create(data: &Path, name: &str) -> PathBuf {
    let dir = data.join(name);
    std::fs::create_dir(&dir).expect("test: directory");
    std::fs::write(dir.join("vectors.wal"), b"").expect("test: a file of it");
    dir
}

/// The directories beside `name` it was moved aside to, each holding the
/// file the create wrote.
fn moved_aside(data: &Path, name: &str) -> usize {
    let prefix = format!("{name}.unreadable-");
    std::fs::read_dir(data)
        .expect("test: read dir")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .inspect(|entry| assert!(entry.path().join("vectors.wal").exists(), "kept whole"))
        .count()
}

fn create(db: &Database, name: &str) -> crate::Result<()> {
    db.create_vector_collection(name, 2, DistanceMetric::Cosine)
}

#[test]
fn the_open_moves_an_interrupted_create_aside_and_its_name_is_free() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(Database::open(dir.path()).expect("test: database"));
    interrupted_create(dir.path(), "foo");

    let db = Database::open(dir.path()).expect("test: reopen");
    assert!(!dir.path().join("foo").exists(), "moved aside");
    assert_eq!(moved_aside(dir.path(), "foo"), 1);
    create(&db, "foo").expect("the name is free");
}

#[test]
fn a_create_moves_aside_an_interrupted_create_of_its_name() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    interrupted_create(dir.path(), "foo");

    create(&db, "foo").expect("the name is free");
    assert_eq!(moved_aside(dir.path(), "foo"), 1);
    assert!(db.get_any_collection("foo").is_some());
}

#[test]
fn a_delete_of_an_interrupted_create_moves_it_aside() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    interrupted_create(dir.path(), "foo");

    db.delete_collection("foo")
        .expect("the delete frees the name");
    assert!(!dir.path().join("foo").exists(), "moved aside");
    assert_eq!(moved_aside(dir.path(), "foo"), 1);
    create(&db, "foo").expect("the name is free");
}

/// A create that fails once it wrote into its directory — here its
/// payload log cannot be made, a directory being in its place — removes
/// the directory and all it wrote: the name is free, with nothing to move
/// aside. It used to remove only an empty directory, and the name was
/// left taken by one without `config.json`.
#[test]
fn a_create_that_fails_leaves_no_directory() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let foo = dir.path().join("foo");
    let made = foo.clone();
    let _made = run_once_at(At::DirectoryMade, move || {
        std::fs::create_dir(made.join("payloads.log")).expect("test: in its way");
    });

    create(&db, "foo").expect_err("the payload log cannot be made");
    assert!(!foo.exists(), "the directory is removed");
    assert_eq!(moved_aside(dir.path(), "foo"), 0);
    create(&db, "foo").expect("the name is free");
}
