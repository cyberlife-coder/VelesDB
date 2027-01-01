use std::time::Duration;

use super::{acquire, acquire_within};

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

/// An error of the system is not a holder: on a file system that has no lock,
/// nobody would ever give the directory back.
#[cfg(target_os = "linux")]
#[test]
fn a_file_that_cannot_be_locked_is_an_error() {
    use std::os::unix::fs::OpenOptionsExt;
    /// Of `open(2)`: a descriptor that names a file and does nothing with it.
    const O_PATH: i32 = 0o10_000_000;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path_only = std::fs::File::options()
        .read(true)
        .custom_flags(O_PATH)
        .open(dir.path())
        .expect("test: a descriptor with no lock");

    let locked = acquire_within(&path_only, Duration::ZERO);

    assert!(locked.is_err(), "{locked:?}");
}

#[test]
fn an_error_names_the_file() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("nowhere").join("lock");

    let error = acquire(&path, Duration::ZERO).expect_err("no directory");

    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains("nowhere"), "{error}");
}
