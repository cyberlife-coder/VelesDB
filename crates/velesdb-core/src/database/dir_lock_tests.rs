use std::time::{Duration, Instant};

use super::{acquire_within, STARTING};
use crate::database::Database;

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

/// With the next test: an open waits, and what it waits for lets it in.
#[test]
fn an_open_is_refused_after_the_wait() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _db = Database::open(dir.path()).expect("test: database");

    let asked = Instant::now();
    assert!(is_refused(dir.path()));

    assert!(asked.elapsed() >= STARTING);
}

/// A process being started has a copy until it runs its program.
#[cfg(unix)]
#[test]
fn a_copy_about_to_be_closed_is_waited_for() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let opened = || std::fs::File::create(&path).expect("test: open");
    let held = opened();
    acquire_within(&held, Duration::ZERO).expect("the first holder");
    let started = held.try_clone().expect("test: a copy");
    drop(held);
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(started);
    });

    let next = acquire_within(&opened(), Duration::from_secs(60));

    assert!(next.is_ok(), "{:?}", next.err());
    closing.join().expect("test: the copy is closed");
}
