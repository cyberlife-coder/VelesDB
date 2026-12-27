use std::time::Duration;

use super::LockedFile;

fn opened(path: &std::path::Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .expect("test: open")
}

#[test]
fn a_second_holder_is_refused_until_the_first_is_dropped() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let held = LockedFile::lock(opened(&path)).expect("the first holder");

    assert!(LockedFile::lock(opened(&path)).is_err());

    drop(held);
    assert!(LockedFile::lock(opened(&path)).is_ok());
}

/// A copy of the descriptor is what a forked process has: it holds the file
/// as its parent does, and keeps it when the parent lets go.
#[cfg(unix)]
#[test]
fn the_lock_lasts_as_long_as_a_copy_of_the_descriptor() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let held = LockedFile::lock(opened(&path)).expect("the first holder");
    let forked = held.try_clone().expect("test: a copy");

    drop(held);
    assert!(
        LockedFile::lock(opened(&path)).is_err(),
        "the copy holds it"
    );

    drop(forked);
    assert!(LockedFile::lock(opened(&path)).is_ok());
}

/// A process being started has a copy until it runs its program.
#[cfg(unix)]
#[test]
fn a_copy_about_to_be_closed_is_waited_for() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let held = LockedFile::lock(opened(&path)).expect("the first holder");
    let started = held.try_clone().expect("test: a copy");
    drop(held);
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(started);
    });

    let next = LockedFile::lock_within(opened(&path), Duration::from_secs(60));

    assert!(next.is_ok(), "{:?}", next.err());
    closing.join().expect("test: the copy is closed");
}
