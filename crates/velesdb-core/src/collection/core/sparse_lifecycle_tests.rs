use super::*;
use crate::index::sparse::persistence::{compact_named, wal_append_upsert, wal_path_for_name};
use crate::index::sparse::SparseVector;

#[test]
fn manifested_named_index_is_discovered_without_inactive_alias() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let index = SparseInvertedIndex::new();
    index.insert(7, &SparseVector::new(vec![(3, 1.5)]));
    compact_named(dir.path(), "title", &index).expect("test: compact");

    let loaded = load_named_sparse_indexes(dir.path()).expect("test: load");
    assert_eq!(loaded.get("title").expect("title index").doc_count(), 1);
    assert!(!loaded.contains_key("title.next"));
}

#[test]
fn hidden_orphan_slot_is_not_discovered() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    std::fs::write(dir.path().join(".sparse-orphan.next.meta"), b"partial")
        .expect("test: write orphan");
    assert!(discover_named_indexes(dir.path())
        .expect("test: listed")
        .is_empty());
}

/// A named index written and not flushed yet has a WAL and no snapshot. It
/// is an index all the same: an open that did not look for the WAL would
/// drop every sparse vector acknowledged since the collection was created.
#[test]
fn a_named_index_that_has_only_a_wal_is_loaded() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let wal = wal_path_for_name(dir.path(), "title");
    wal_append_upsert(&wal, 7, &SparseVector::new(vec![(3, 1.5)])).expect("test: append");

    let loaded = load_named_sparse_indexes(dir.path()).expect("test: load");

    assert_eq!(
        loaded.get("title").map(SparseInvertedIndex::doc_count),
        Some(1),
        "the acknowledged vector is read back from the WAL"
    );
}

/// A file that only looks like an index's — its name is one no index can
/// have — is the file of no index: the open neither loads nor moves it.
#[test]
fn a_file_whose_name_is_no_index_name_is_left_alone() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    for file in ["sparse-a.b.wal", "sparse-.meta", "sparse-no good.snapshot"] {
        std::fs::write(dir.path().join(file), b"not an index").expect("test: write");
    }

    let loaded = load_named_sparse_indexes(dir.path()).expect("test: load");

    assert!(loaded.is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).expect("test: dir").count(), 3);
}

/// A named index whose move aside was interrupted may have nothing left
/// but its marker: the marker is a file that tells of the index.
#[test]
fn an_index_that_has_only_the_marker_of_a_move_is_discovered() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    std::fs::write(
        dir.path().join("sparse-title.moving-aside"),
        b"1700000000000",
    )
    .expect("test: marker");

    let loaded = load_named_sparse_indexes(dir.path()).expect("test: load");

    assert!(loaded.is_empty());
    assert_eq!(
        std::fs::read_dir(dir.path()).expect("test: dir").count(),
        0,
        "the move is finished: the marker is removed"
    );
}

/// A directory that cannot be listed hides every named index it holds.
#[test]
fn a_directory_that_cannot_be_listed_fails_the_load() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let gone = dir.path().join("not-there");

    assert!(load_named_sparse_indexes(&gone).is_err());
}
