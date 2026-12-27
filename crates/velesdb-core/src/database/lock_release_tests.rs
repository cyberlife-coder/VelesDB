//! What holds the lock of a data directory: the open database, and the copy
//! of it a forked process has.

use super::Database;

fn refused(dir: &std::path::Path) -> bool {
    matches!(Database::open(dir), Err(e) if e.code() == "VELES-031")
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
    assert!(refused(dir.path()), "the forked process has it open");

    drop(forked);
    let again = Database::open(dir.path());
    assert!(again.is_ok(), "{:?}", again.err());
}

#[test]
fn an_open_database_stays_locked() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _db = Database::open(dir.path()).expect("test: database");

    assert!(refused(dir.path()));
    assert!(refused(dir.path()), "a refused open gives nothing back");
}
