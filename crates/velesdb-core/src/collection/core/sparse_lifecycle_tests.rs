use super::*;
use crate::index::sparse::persistence::{compact_named, wal_append_upsert, wal_path_for_name};
use crate::index::sparse::SparseVector;

#[test]
fn manifested_named_index_is_discovered_without_inactive_alias() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let index = SparseInvertedIndex::new();
    index.insert(7, &SparseVector::new(vec![(3, 1.5)]));
    compact_named(dir.path(), "title", &index).expect("test: compact");

    let loaded = load_named_sparse_indexes(dir.path());
    assert_eq!(loaded.get("title").expect("title index").doc_count(), 1);
    assert!(!loaded.contains_key("title.next"));
}

#[test]
fn hidden_orphan_slot_is_not_discovered() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    std::fs::write(dir.path().join(".sparse-orphan.next.meta"), b"partial")
        .expect("test: write orphan");
    assert!(discover_named_indexes(dir.path()).is_empty());
}

/// A named index written and not flushed yet has a WAL and no snapshot. It
/// is an index all the same: an open that did not look for the WAL would
/// drop every sparse vector acknowledged since the collection was created.
#[test]
fn a_named_index_that_has_only_a_wal_is_loaded() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let wal = wal_path_for_name(dir.path(), "title");
    wal_append_upsert(&wal, 7, &SparseVector::new(vec![(3, 1.5)])).expect("test: append");

    let loaded = load_named_sparse_indexes(dir.path());

    assert_eq!(
        loaded.get("title").map(SparseInvertedIndex::doc_count),
        Some(1),
        "the acknowledged vector is read back from the WAL"
    );
}
