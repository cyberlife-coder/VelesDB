//! The faults of a sparse index load, and the marked move aside.

use std::path::Path;

use super::load_fault::LoadFault;
use super::persistence::{
    compact_named, finish_interrupted_move, load_for_open, move_index_aside, wal_append_upsert,
    wal_path_for_name,
};
use super::persistence_wal::appender_in;
use super::{load_hooks, SparseInvertedIndex, SparseVector};

/// An index `title` with a published snapshot and an entry in its WAL.
fn index_on_disk(dir: &Path) {
    let index = SparseInvertedIndex::new();
    index.insert(7, &SparseVector::new(vec![(3, 1.5)]));
    compact_named(dir, "title", &index).expect("test: compact");
    let wal = wal_path_for_name(dir, "title");
    wal_append_upsert(&wal, 8, &SparseVector::new(vec![(4, 1.0)])).expect("test: append");
}

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .expect("test: dir")
        .map(|entry| entry.expect("test: entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

fn load(dir: &Path) -> Result<Option<SparseInvertedIndex>, LoadFault> {
    load_for_open(&mut appender_in(dir).lock(), dir, "title")
}

#[test]
fn a_file_that_is_not_there_is_missing_and_any_other_io_error_failed() {
    let file = Path::new("sparse.meta");
    let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);

    assert!(matches!(
        LoadFault::io("metadata", file, &gone),
        LoadFault::Missing(_)
    ));
    assert!(matches!(
        LoadFault::io("metadata", file, &denied),
        LoadFault::Failed(_)
    ));
}

#[test]
fn a_snapshot_file_that_does_not_decode_is_undecodable() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    std::fs::write(dir.path().join(".sparse-title.next.meta"), [0xFF; 9]).expect("test: damage");

    assert!(matches!(load(dir.path()), Err(LoadFault::Undecodable(_))));
}

#[test]
fn a_manifest_of_another_version_is_a_failed_load_not_an_undecodable_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    let manifest = dir.path().join("sparse-title.snapshot");
    let mut bytes = std::fs::read(&manifest).expect("test: manifest");
    bytes[0] = 9;
    std::fs::write(&manifest, bytes).expect("test: a later version");

    assert!(matches!(load(dir.path()), Err(LoadFault::Failed(_))));
}

#[test]
fn a_wal_of_a_snapshot_whose_manifest_is_gone_is_a_missing_file() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    std::fs::remove_file(dir.path().join("sparse-title.snapshot")).expect("test: lose it");

    assert!(matches!(load(dir.path()), Err(LoadFault::Missing(_))));
}

/// The marker is written before the first rename and removed after the
/// last: a move that ran to its end leaves the files under one time and no
/// marker.
#[test]
fn a_move_aside_keeps_every_file_under_one_time_and_leaves_no_marker() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    let before = names(dir.path());

    let moved = move_index_aside(dir.path(), "title").expect("test: moved");

    assert_eq!(moved.len(), before.len());
    let after = names(dir.path());
    let time = after[0]
        .rsplit_once(".unreadable-")
        .expect("test: a quarantine name")
        .1
        .to_string();
    let expected: Vec<_> = before
        .iter()
        .map(|name| format!("{name}.unreadable-{time}"))
        .collect();
    assert_eq!(after, expected);
}

/// A move that stops leaves its marker, and the marker alone tells the
/// next open of it: the move is finished under the time it holds.
#[test]
fn an_interrupted_move_is_finished_under_the_time_its_marker_holds() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    let stopped = load_hooks::fail_the_move_at(".sparse-title.next.idx");
    move_index_aside(dir.path(), "title").expect_err("test: the move stops");
    drop(stopped);
    let marker = dir.path().join("sparse-title.moving-aside");
    let begun = std::fs::read_to_string(&marker).expect("test: the marker is there");

    let finished = finish_interrupted_move(dir.path(), "title")
        .expect("test: finished")
        .expect("test: a move was marked");

    assert_eq!(
        finished,
        [
            dir.path()
                .join(format!(".sparse-title.next.idx.unreadable-{begun}")),
            dir.path()
                .join(format!("sparse-title.wal.unreadable-{begun}")),
        ],
        "the files the first move had not reached"
    );
    assert!(finished.iter().all(|kept| kept.is_file()));
    assert!(!marker.exists());
    assert!(names(dir.path())
        .iter()
        .all(|name| name.ends_with(&format!(".unreadable-{begun}"))));
}

/// A file that cannot be looked at is not one that is not there: the marker
/// stays, and the next open moves it.
#[test]
fn a_move_keeps_its_marker_when_a_file_cannot_be_looked_at() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());

    let refused = crate::storage::presence::fault::at_the_next_look("sparse-title.wal");
    move_index_aside(dir.path(), "title").expect_err("not looked at");
    drop(refused);

    assert!(dir.path().join("sparse-title.moving-aside").is_file());
    let finished = finish_interrupted_move(dir.path(), "title")
        .expect("test: finished")
        .expect("test: a move was marked");
    assert_eq!(finished.len(), 1, "the WAL: {finished:?}");
    assert!(!dir.path().join("sparse-title.wal").is_file());
}

#[test]
fn no_marker_means_no_move_to_finish_whatever_quarantine_files_are_there() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    std::fs::write(
        dir.path()
            .join("sparse-title.snapshot.unreadable-1700000000000"),
        b"old",
    )
    .expect("test: an older quarantine");
    let before = names(dir.path());

    let finished = finish_interrupted_move(dir.path(), "title").expect("test: nothing to do");

    assert!(finished.is_none());
    assert_eq!(names(dir.path()), before);
}

/// A marker behind a move whose every file went — the process stopped
/// before it removed the marker — is removed, and moves nothing.
#[test]
fn a_marker_alone_is_removed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    std::fs::write(
        dir.path().join("sparse-title.moving-aside"),
        b"1700000000000",
    )
    .expect("test: marker");

    let finished = finish_interrupted_move(dir.path(), "title").expect("test: finished");

    assert_eq!(finished, Some(Vec::new()));
    assert_eq!(names(dir.path()), Vec::<String>::new());
}

/// A marker whose time cannot be read still says that a move began.
#[test]
fn a_marker_without_a_time_still_finishes_the_move() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    index_on_disk(dir.path());
    std::fs::write(dir.path().join("sparse-title.moving-aside"), b"").expect("test: marker");

    let finished = finish_interrupted_move(dir.path(), "title")
        .expect("test: finished")
        .expect("test: a move was marked");

    assert_eq!(finished.len(), 5, "{finished:?}");
    assert!(names(dir.path())
        .iter()
        .all(|name| name.contains(".unreadable-")));
}
