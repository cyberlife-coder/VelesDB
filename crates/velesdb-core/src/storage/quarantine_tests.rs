//! Tests for the quarantine names: nothing kept is ever replaced.

use super::{
    is_quarantine_name, keep_bytes_beside, keep_parts_beside, move_aside_at, move_directory_aside,
    move_directory_aside_at,
};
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
    assert!(is_quarantine_name(kept.file_name().unwrap()));
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"entries",
        "the file is left"
    );

    let _sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    assert!(
        keep_bytes_beside(&file, b"tail").is_err(),
        "bytes whose name may not be on disk are not reported kept"
    );
}

#[test]
fn test_a_directory_is_moved_aside_whole() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("docs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("config.json"), b"{}").unwrap();

    let moved = move_directory_aside(&dir).unwrap();

    assert!(!dir.exists());
    assert!(is_quarantine_name(moved.file_name().unwrap()));
    assert_eq!(std::fs::read(moved.join("config.json")).unwrap(), b"{}");
}

#[test]
fn test_a_directory_moved_aside_never_replaces_an_earlier_one() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("docs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a"), b"first").unwrap();
    let first = move_directory_aside_at(&dir, 7).unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a"), b"second").unwrap();

    let second = move_directory_aside_at(&dir, 7).unwrap();

    assert_eq!(first, data.path().join("docs.unreadable-7"));
    assert_eq!(second, data.path().join("docs.unreadable-7-1"));
    assert_eq!(std::fs::read(first.join("a")).unwrap(), b"first");
    assert_eq!(std::fs::read(second.join("a")).unwrap(), b"second");
}

#[test]
fn test_a_directory_that_is_not_there_is_not_moved_aside() {
    let data = tempfile::tempdir().unwrap();

    assert!(move_directory_aside(&data.path().join("docs")).is_err());

    assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
}

/// A copy that stops half way is a copy of nothing: the bytes are still in
/// the file, and every open that fails so would leave one more.
#[test]
fn test_a_copy_that_could_not_be_written_whole_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("payloads.log");
    std::fs::write(&log, b"abc").unwrap();

    let stopped = keep_parts_beside(&log, &[1..2, 2..9]).expect_err("three bytes in all");

    assert_eq!(stopped.kind(), std::io::ErrorKind::UnexpectedEof);
    assert_eq!(std::fs::read(&log).unwrap(), b"abc");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
