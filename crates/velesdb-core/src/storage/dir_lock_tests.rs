use std::time::Duration;

use super::acquire_within;

/// A process being started has a copy until it runs its program.
#[cfg(unix)]
#[test]
fn a_copy_about_to_be_closed_is_waited_for() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("lock");
    let opened = || std::fs::File::create(&path).expect("test: open");
    let held = opened();
    assert!(acquire_within(&held, Duration::ZERO).expect("test: lock"));
    let started = held.try_clone().expect("test: a copy");
    drop(held);
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(started);
    });

    let next = acquire_within(&opened(), Duration::from_secs(60));

    assert!(next.expect("test: lock"), "the copy was waited for");
    closing.join().expect("test: the copy is closed");
}
