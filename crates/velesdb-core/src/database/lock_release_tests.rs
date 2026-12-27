//! A closed database gives its lock back, whatever still has a copy of the
//! lock file's descriptor: a process that starts another one hands it a copy
//! of every descriptor, until the new one runs its program.

#![cfg(unix)]

use super::Database;

#[test]
fn a_closed_database_opens_again_while_another_process_has_its_descriptor() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let Database {
        _lock_file: lock, ..
    } = &db;
    let inherited = lock.try_clone().expect("test: a copy");

    drop(db);

    let again = Database::open(dir.path());
    assert!(again.is_ok(), "{:?}", again.err());
    drop(inherited);
}

/// An open one keeps it, copy or not.
#[test]
fn an_open_database_stays_locked() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _db = Database::open(dir.path()).expect("test: database");

    let second = Database::open(dir.path());

    assert!(
        matches!(&second, Err(e) if e.code() == "VELES-031"),
        "{:?}",
        second.err()
    );
}
