//! One collection directory under two names — a link beside it — and a
//! collection directory that is itself a link: what is opened, what is
//! refused, and what a delete removes.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::sync::Arc;

use super::open_hooks::{counted, reset_counts, run_once_at, At, Counted};
use super::Database;
use crate::distance::DistanceMetric;
use crate::error::Error;

fn create(db: &Database, name: &str) -> crate::Result<()> {
    db.create_vector_collection(name, 2, DistanceMetric::Cosine)
}

/// A data directory with the collection `docs` and a link `alias` to its
/// directory.
fn data_with_docs_and_alias() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "docs").expect("test: collection");
    drop(db);
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: link");
    dir
}

/// Two names that lead to one directory are one collection: it is loaded
/// once, under the directory's own name, whatever order the entries are
/// listed in.
#[test]
fn a_directory_and_a_link_to_it_are_loaded_once_under_the_name_of_the_directory() {
    let dir = data_with_docs_and_alias();

    let db = Database::open(dir.path()).expect("test: database");

    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
}

/// A getter of the other name does not open the directory a second time —
/// two handles over one set of files — and says why once, not at every
/// call.
#[test]
fn a_getter_of_a_link_to_an_open_collection_is_refused_and_logged_once() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");
    reset_counts();

    for _ in 0..3 {
        assert!(db.get_any_collection("alias").is_none());
    }

    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
    assert_eq!(
        counted(Counted::RefusalsLogged),
        1,
        "once for the name and its holder"
    );
}

/// A directory that cannot be looked at is not one that is not there: the
/// getter has no way to answer an error, and logs it, once.
#[cfg(unix)]
#[test]
fn a_getter_of_a_directory_that_cannot_be_looked_at_says_so_once() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");
    let around = dir.path().join("around");
    std::os::unix::fs::symlink(&around, &around).expect("test: a link to itself");
    reset_counts();

    for _ in 0..3 {
        assert!(db.get_any_collection("around").is_none());
        assert!(db.get_any_collection("nowhere").is_none());
    }

    assert_eq!(counted(Counted::RefusalsLogged), 1);
}

/// A getter of a name that leads nowhere yet, and the create that makes
/// the directory it leads to in between: the directory is the create's,
/// and stays claimed for it once the getter is done.
#[test]
fn a_directory_made_while_a_getter_of_another_name_looks_stays_the_creates() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    symlink(dir.path().join("docs"), dir.path().join("alias")).expect("test: dangling link");
    let other = Arc::clone(&db);
    let _hook = run_once_at(At::Claiming, move || {
        std::thread::spawn(move || create(&other, "docs"))
            .join()
            .expect("test: the create's thread")
            .expect("the create");
    });

    let through_the_link = db.get_any_collection("alias");

    assert!(through_the_link.is_none(), "open as 'docs'");
    assert!(db.get_any_collection("alias").is_none(), "and still");
    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
}

/// A create under a name whose path is a link is refused: something is
/// there.
#[test]
fn a_create_over_a_link_finds_the_name_taken() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");

    let created = create(&db, "alias");

    assert!(
        matches!(&created, Err(Error::CollectionExists(_))),
        "{created:?}"
    );
}

/// Deleted by its second name, the collection would go from under the first.
#[test]
fn a_delete_of_a_link_to_an_open_collection_is_refused_naming_it() {
    let dir = data_with_docs_and_alias();
    let db = Database::open(dir.path()).expect("test: database");

    let refused = db.delete_collection("alias").expect_err("refused");

    assert!(
        matches!(&refused, Error::CollectionUnopenable { reason, .. } if reason.contains("'docs'")),
        "{refused:?}"
    );
    assert!(std::fs::symlink_metadata(dir.path().join("alias")).is_ok());
    assert!(db.get_vector_collection("docs").is_some(), "still open");
}

/// A collection whose directory is a link — to another disk — is deleted
/// like any other: the directory the link leads to, then the link.
#[test]
fn a_delete_of_a_collection_behind_a_link_removes_the_directory_and_the_link() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    create(&db, "docs").expect("test: collection");
    drop(db);
    let target = elsewhere.path().join("docs-data");
    std::fs::rename(dir.path().join("docs"), &target).expect("test: move");
    symlink(&target, dir.path().join("docs")).expect("test: link");
    let db = Database::open(dir.path()).expect("test: database");
    assert!(db.get_vector_collection("docs").is_some(), "test: open");

    db.delete_collection("docs").expect("the delete");

    assert!(!target.exists(), "the collection's files are removed");
    assert!(
        std::fs::symlink_metadata(dir.path().join("docs")).is_err(),
        "and so is the link"
    );
    create(&db, "docs").expect("the name is free");
}
