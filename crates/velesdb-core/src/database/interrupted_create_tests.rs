//! A create writes a marker in its directory first (`create_marker`) and
//! removes it last, once its `config.json` is durable. A directory of the
//! data directory that holds the marker and no `config.json` is a create
//! that did not finish: its name is free — the database's open, a create
//! and a delete of the name move it aside whole, under a quarantine name —
//! and a create that fails removes what it wrote, so it leaves no such
//! directory behind.
//!
//! Any other directory without `config.json` is no collection, and is not
//! the database's: it is left as it is, listed nowhere, and a create or a
//! delete of its name is refused, naming it.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::open_hooks::{run_once_at, At};
use super::Database;
use crate::distance::DistanceMetric;

const MARKER: &str = super::create_marker::NAME;

/// What a create that stopped after its storage files and before its
/// `config.json` leaves: the directory of `name`, with its marker and a
/// vector WAL.
fn interrupted_create(data: &Path, name: &str) -> PathBuf {
    let dir = data.join(name);
    std::fs::create_dir(&dir).expect("test: directory");
    std::fs::write(dir.join(MARKER), b"").expect("test: the create's marker");
    std::fs::write(dir.join("vectors.wal"), b"").expect("test: a file of it");
    dir
}

/// A directory the database did not make, under a name a collection could
/// have: another program's state kept in the data directory.
fn foreign(data: &Path, name: &str) -> PathBuf {
    let dir = data.join(name);
    std::fs::create_dir(&dir).expect("test: directory");
    std::fs::write(dir.join("integrity-chain.jsonl"), b"{\"seq\":1}\n").expect("test: its file");
    dir
}

/// The files of `dir`, by name, with their bytes.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("test: read dir")
        .flatten()
        .map(|entry| {
            let bytes = std::fs::read(entry.path()).expect("test: read file");
            (entry.file_name().to_string_lossy().into_owned(), bytes)
        })
        .collect();
    files.sort();
    files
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

/// The refusal of a create or a delete of the name of a foreign directory:
/// its own code, naming the directory, which is left as it was.
fn assert_refused_naming(error: &crate::Error, dir: &Path) {
    assert_eq!(error.code(), "VELES-039", "{error}");
    let message = error.to_string();
    assert!(message.contains("is no collection"), "{message}");
    let canonical = dir.canonicalize().expect("test: canonical path");
    let named = [dir, canonical.as_path()]
        .iter()
        .any(|path| message.contains(&path.display().to_string()));
    assert!(named, "names the directory: {message}");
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

/// The marker is in the directory before the create writes anything else
/// in it, and is gone once the create returns.
#[test]
fn a_create_writes_its_marker_first_and_removes_it_last() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let foo = dir.path().join("foo");
    let seen = Rc::new(Cell::new(None));
    let (made, saw) = (foo.clone(), Rc::clone(&seen));
    let _made = run_once_at(At::DirectoryMade, move || {
        let names: Vec<_> = std::fs::read_dir(&made)
            .expect("test: read dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        saw.set(Some(names == [MARKER]));
    });

    create(&db, "foo").expect("test: create");
    assert_eq!(seen.get(), Some(true), "the marker alone, first");
    assert!(!foo.join(MARKER).exists(), "removed last");
    assert!(foo.join("config.json").exists());
}

/// A create that stopped after its `config.json` was durable and before
/// it removed its marker made a collection: the open loads it, and
/// removes the marker.
#[test]
fn an_open_finishes_a_create_that_stopped_after_its_config() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "foo").expect("test: create");
    drop(db);
    std::fs::write(dir.path().join("foo").join(MARKER), b"").expect("test: marker left");

    let db = Database::open(dir.path()).expect("test: reopen");
    assert!(db.get_any_collection("foo").is_some(), "loaded");
    assert!(
        !dir.path().join("foo").join(MARKER).exists(),
        "marker removed"
    );
    assert_eq!(moved_aside(dir.path(), "foo"), 0);
}

/// Another program's state under the data directory — a directory with a
/// collection's name and neither `config.json` nor the create's marker —
/// is no collection: every open leaves it byte for byte as it was, and
/// lists no collection for it.
#[test]
fn a_foreign_directory_survives_every_open_as_it_was() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let state = foreign(dir.path(), "_premium_audit");
    let before = files(&state);

    for _ in 0..3 {
        let db = Database::open(dir.path()).expect("test: open");
        assert!(db.list_collections().is_empty(), "no collection");
        drop(db);
        assert_eq!(files(&state), before, "left as it was");
    }
    assert_eq!(moved_aside(dir.path(), "_premium_audit"), 0);
}

#[test]
fn a_create_of_a_foreign_directory_s_name_is_refused_naming_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let foo = foreign(dir.path(), "foo");
    let before = files(&foo);

    let error = create(&db, "foo").expect_err("not the database's directory");
    assert_refused_naming(&error, &foo);
    assert_eq!(files(&foo), before, "left as it was");
    assert!(db.get_any_collection("foo").is_none());
}

#[test]
fn a_delete_of_a_foreign_directory_s_name_is_refused_naming_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let foo = foreign(dir.path(), "foo");
    let before = files(&foo);

    let error = db
        .delete_collection("foo")
        .expect_err("not the database's directory");
    assert_refused_naming(&error, &foo);
    assert_eq!(files(&foo), before, "left as it was");
}
