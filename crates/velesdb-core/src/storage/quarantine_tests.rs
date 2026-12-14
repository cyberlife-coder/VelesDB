//! Tests for the quarantine names: nothing kept is ever replaced.

use super::{keep_bytes_beside, move_aside_at};
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};

#[test]
fn test_a_file_moved_aside_never_replaces_an_earlier_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("edges.wal");
    std::fs::write(&file, b"first").unwrap();
    let first = move_aside_at(&file, 42).unwrap();
    std::fs::write(&file, b"second").unwrap();

    let second = move_aside_at(&file, 42).unwrap();

    assert_eq!(first, dir.path().join("edges.wal.unreadable-42"));
    assert_eq!(second, dir.path().join("edges.wal.unreadable-42-1"));
    assert_eq!(std::fs::read(&first).unwrap(), b"first");
    assert_eq!(std::fs::read(&second).unwrap(), b"second");
    assert!(!file.exists());
}

#[test]
fn test_a_file_that_is_not_there_leaves_no_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("edges.wal");

    assert!(move_aside_at(&file, 42).is_err());

    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn test_bytes_kept_beside_a_file_are_durable_before_they_are_reported_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("edges.wal");
    std::fs::write(&file, b"entries").unwrap();

    let kept = keep_bytes_beside(&file, b"tail").unwrap();

    assert_eq!(std::fs::read(&kept).unwrap(), b"tail");
    let name = kept.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("edges.wal.unreadable-"), "{name}");
    assert_eq!(std::fs::read(&file).unwrap(), b"entries", "the file is left");

    let _sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    assert!(
        keep_bytes_beside(&file, b"tail").is_err(),
        "bytes whose name may not be on disk are not reported kept"
    );
}
