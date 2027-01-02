//! A create is whole: the collection is built in a staging directory of
//! its own, `.creating-<unix ms>-<n>/<name>` in the data directory, and
//! renamed onto its name once its `config.json` is durable (`dir_moves`,
//! `registration::Reservation`). A crash at any point leaves the whole
//! collection under the name, or nothing, and the database's open removes
//! the staging directory; a create that fails removes it with all it
//! wrote.
//!
//! A directory under a collection's name without `config.json` was not
//! made by the database: it is left as it is, listed nowhere, and a create
//! or a delete of its name is refused, naming it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::open_hooks::{run_once_at, At};
use super::Database;
use crate::distance::DistanceMetric;
use crate::point::Point;

fn create(db: &Database, name: &str) -> crate::Result<()> {
    db.create_vector_collection(name, 2, DistanceMetric::Cosine)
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

/// The directory a create of `name` builds in, under `data`.
fn staged(data: &Path, name: &str) -> PathBuf {
    let staging: Vec<String> = entries(data)
        .into_iter()
        .filter(|entry| entry.starts_with(".creating-"))
        .collect();
    assert_eq!(staging.len(), 1, "one staging directory: {staging:?}");
    data.join(&staging[0]).join(name)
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

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("test: mkdir");
    for entry in std::fs::read_dir(from).expect("test: read dir").flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("test: copy");
        }
    }
}

type Crashed = Rc<RefCell<Option<tempfile::TempDir>>>;

/// Arms a copy of the data directory `data` when a create reaches `at`:
/// what a crash at that point leaves on disk.
fn crash_copy_at(at: At, data: &Path) -> (crate::hook_guard::Armed, Crashed) {
    let copy = Rc::new(RefCell::new(None));
    let (from, into) = (data.to_path_buf(), Rc::clone(&copy));
    let armed = run_once_at(at, move || {
        let crashed = tempfile::tempdir().expect("test: tempdir");
        copy_dir(&from, crashed.path());
        *into.borrow_mut() = Some(crashed);
    });
    (armed, copy)
}

/// What a database opened on the copy finds under `foo` — whether a
/// collection, which then takes a point and finds it — and the entries
/// the open left in the copy.
fn after_crash(copy: &Crashed) -> (bool, Vec<String>) {
    let crashed = copy
        .borrow_mut()
        .take()
        .expect("test: the point was reached");
    let db = Database::open(crashed.path()).expect("an open after the crash");
    let found = db.get_vector_collection("foo").is_some_and(|created| {
        created
            .upsert([Point::new(1, vec![0.1, 0.2], None)])
            .expect("a whole collection takes a point");
        created.get(&[1])[0].is_some()
    });
    drop(db);
    (found, entries(crashed.path()))
}

/// A crash before the rename onto the name leaves nothing under it; a
/// crash after it leaves the whole collection. The open removes the
/// staging directory either way.
#[test]
fn a_crash_at_any_point_of_a_create_leaves_the_collection_whole_or_nothing() {
    let points = [
        (At::DirectoryMade, false),
        (At::Built, false),
        (At::Published, true),
    ];
    for (at, whole) in points {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open(dir.path()).expect("test: database");
        let (_armed, copy) = crash_copy_at(at, dir.path());

        create(&db, "foo").expect("the create");

        let (found, left) = after_crash(&copy);
        assert_eq!(found, whole, "a crash at {at:?}");
        let expected: &[&str] = if whole {
            &["foo", "velesdb.lock"]
        } else {
            &["velesdb.lock"]
        };
        assert_eq!(left, expected, "after a crash at {at:?} and an open");
    }
}

/// A create that returned leaves its collection under the name, and no
/// staging directory.
#[test]
fn a_create_leaves_its_collection_and_nothing_else() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");

    create(&db, "foo").expect("test: create");

    assert_eq!(entries(dir.path()), ["foo", "velesdb.lock"]);
    assert!(dir.path().join("foo").join("config.json").exists());
    drop(db);
    let db = Database::open(dir.path()).expect("test: reopen");
    assert!(db.get_vector_collection("foo").is_some());
}

/// A create that fails once it wrote into its staging directory — here
/// its payload log cannot be made, a directory being in its place —
/// removes the staging directory and all it wrote: nothing is under the
/// name, and the name is free.
#[test]
fn a_create_that_fails_leaves_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let data = dir.path().to_path_buf();
    let _made = run_once_at(At::DirectoryMade, move || {
        std::fs::create_dir(staged(&data, "foo").join("payloads.log")).expect("test: in its way");
    });

    create(&db, "foo").expect_err("the payload log cannot be made");

    assert_eq!(entries(dir.path()), ["velesdb.lock"]);
    create(&db, "foo").expect("the name is free");
}

/// Something put under the name while the create built — another
/// program's directory — is not replaced: the create is refused, its
/// staging directory removed, and the directory left as it was.
#[test]
fn a_create_never_replaces_what_took_its_name_meanwhile() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let data = dir.path().to_path_buf();
    let _built = run_once_at(At::Built, move || drop(foreign(&data, "foo")));

    let refused = create(&db, "foo").expect_err("the name is taken");

    assert!(
        matches!(refused, crate::Error::CollectionExists(_)),
        "{refused}"
    );
    let foo = dir.path().join("foo");
    assert_eq!(files(&foo).len(), 1, "left as it was");
    assert!(!foo.join("config.json").exists());
    assert_eq!(entries(dir.path()), ["foo", "velesdb.lock"]);
    assert!(db.get_any_collection("foo").is_none());
}

/// A staging directory a crash left holding a whole collection — built,
/// not renamed — is removed by the open, and loaded nowhere.
#[test]
fn an_open_removes_a_staging_directory_and_loads_none_of_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "foo").expect("test: create");
    drop(db);
    let staging = dir.path().join(".creating-1-0");
    std::fs::create_dir(&staging).expect("test: mkdir");
    std::fs::rename(dir.path().join("foo"), staging.join("foo")).expect("test: built, not renamed");

    let db = Database::open(dir.path()).expect("test: reopen");

    assert!(db.list_collections().is_empty());
    assert_eq!(entries(dir.path()), ["velesdb.lock"]);
    create(&db, "foo").expect("the name is free");
}

/// The refusal of a create or a delete of the name of a foreign directory:
/// its own code, naming the directory, which is left as it was.
fn assert_refused_naming(error: &crate::Error, dir: &Path) {
    assert_eq!(error.code(), "VELES-039", "{error}");
    let message = error.to_string();
    assert!(message.contains("is no collection"), "{message}");
    let name = dir.file_name().expect("test: a name").to_string_lossy();
    let named = format!("`{name}` of the data directory");
    assert!(message.contains(&named), "names the directory: {message}");
    let data = dir.parent().expect("test: a parent").display().to_string();
    assert!(!message.contains(&data), "not where it is: {message}");
}

/// Another program's state under the data directory — a directory with a
/// collection's name and no `config.json` — is no collection: every open
/// leaves it byte for byte as it was, and lists no collection for it.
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
    assert_eq!(entries(dir.path()), ["_premium_audit", "velesdb.lock"]);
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
