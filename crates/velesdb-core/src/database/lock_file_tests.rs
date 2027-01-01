//! A data directory is one database's: `velesdb.lock` in it is locked while
//! the database is open.

use std::time::Instant;

use super::Database;
use crate::storage::dir_lock::STARTING;

fn is_refused(dir: &std::path::Path) -> bool {
    matches!(Database::open(dir), Err(e) if e.code() == "VELES-031")
}

#[test]
fn an_open_database_stays_locked() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _db = Database::open(dir.path()).expect("test: database");

    assert!(is_refused(dir.path()));
    assert!(is_refused(dir.path()), "a refused open gives nothing back");
}

/// A program that forks and leaves its child the database, as one that goes
/// to the background does. The copy of the descriptor is the child's.
#[cfg(unix)]
#[test]
fn a_database_left_to_a_forked_process_stays_locked() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let Database {
        _lock_file: lock, ..
    } = &db;
    let forked = lock.try_clone().expect("test: a copy");

    drop(db);
    assert!(is_refused(dir.path()), "the forked process has it open");

    drop(forked);
    let again = Database::open(dir.path());
    assert!(again.is_ok(), "{:?}", again.err());
}

/// With `storage::dir_lock`'s own test: an open waits, and what it waits for
/// lets it in.
#[test]
fn an_open_is_refused_after_the_wait() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _db = Database::open(dir.path()).expect("test: database");

    let asked = Instant::now();
    assert!(is_refused(dir.path()));

    assert!(asked.elapsed() >= STARTING);
}
