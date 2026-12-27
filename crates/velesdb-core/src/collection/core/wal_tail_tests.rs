//! What an open leaves in a WAL it could not read to its end, and what a
//! write that was refused leaves in one — through the collection's own
//! API, on the files as they are on disk.
//!
//! The three WALs these tests drive — `edges.wal`, `bm25.wal`, a sparse
//! index's WAL — are length-prefixed: a replay stops at the first entry it
//! cannot read whole. Whatever sits behind that point is never read again.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::point::Point;
#[cfg(unix)]
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};
use crate::DistanceMetric;

fn graph(path: &Path) -> Collection {
    let graph = Collection::create_graph_collection(
        path.to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in 1..=4 {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
}

fn edge(id: u64, source: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, source, target, "KNOWS").expect("test: edge")
}

/// What a crash in the middle of an append leaves at the end of `file`: a
/// length prefix that declares more bytes than follow it.
fn tear(file: &Path) {
    let mut wal = std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .expect("test: the WAL is there");
    wal.write_all(&[200, 0, 0, 0, 1, 2, 3])
        .expect("test: torn tail");
}

fn files_named(dir: &Path, start: &str) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .expect("test: dir")
        .map(|entry| entry.expect("test: entry").path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(start))
        })
        .collect();
    found.sort();
    found
}

/// An edge acknowledged after an open that found a torn tail in
/// `edges.wal` is read back by the next open: the open cut the tail, so
/// the edge was not appended behind bytes no replay reads past. The bytes
/// cut are kept beside the WAL.
#[test]
fn an_edge_added_behind_a_torn_wal_tail_survives_the_next_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    drop(graph);
    tear(&dir.path().join("edges.wal"));

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    reopened
        .add_edge(edge(2, 2, 3))
        .expect("test: acknowledged");
    drop(reopened);

    let again = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(again.edge_count(), 2, "the acknowledged edge is read back");
    let kept = files_named(dir.path(), "edges.wal.unreadable-");
    assert_eq!(kept.len(), 1, "the bytes cut are kept: {kept:?}");
    assert_eq!(
        std::fs::read(&kept[0]).expect("test: kept"),
        [200, 0, 0, 0, 1, 2, 3]
    );
}

/// An edge the store refuses — its id is taken — leaves nothing in the
/// WAL. Left there, it is replayed onto any snapshot that no longer holds
/// the edge it collided with: here the one a flush writes after the node
/// of that edge was deleted, when the process stops before the WAL is
/// emptied behind it.
#[test]
fn a_refused_edge_is_not_replayed_onto_a_later_snapshot() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("edges.wal");
    let graph = graph(dir.path());
    graph.add_edge(edge(5, 1, 2)).expect("test: edge 5");
    graph.flush().expect("test: snapshot holds edge 5");

    graph
        .add_edge(edge(5, 3, 4))
        .expect_err("the id is taken: refused");
    graph.delete(&[1]).expect("test: node 1 and its edges go");
    let before_the_flush = std::fs::read(&wal).expect("test: WAL");
    graph.flush().expect("test: snapshot without edge 5");
    drop(graph);
    // The process stopped between the snapshot and the truncation.
    std::fs::write(&wal, before_the_flush).expect("test: WAL as it was");

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(reopened.edge_count(), 0, "the refused edge never existed");
}

/// The append that creates `edges.wal` is acknowledged like any other. If
/// the directory entry of the new file cannot be made durable, a power cut
/// loses the file and the edge with it: the edge is refused, and nothing
/// of it is left to replay.
#[cfg(unix)] // only there is a directory synced
#[test]
fn an_edge_wal_created_in_a_directory_that_cannot_be_synced_acknowledges_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    {
        let _sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        graph
            .add_edge(edge(1, 1, 2))
            .expect_err("the WAL's directory entry is not durable");
    }
    assert_eq!(graph.edge_count(), 0, "nothing was applied");
    assert!(
        !dir.path().join("edges.wal").exists(),
        "the file that could not be made durable is removed"
    );

    graph
        .add_edge(edge(1, 1, 2))
        .expect("the next append syncs");
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(reopened.edge_count(), 1);
}

fn document(id: u64, text: &str) -> Point {
    Point::new(
        id,
        vec![0.1, 0.2, 0.3, 0.4],
        Some(serde_json::json!({ "content": text })),
    )
}

fn found(collection: &Collection, word: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = collection
        .text_search(word, 10)
        .expect("test: text search")
        .into_iter()
        .map(|hit| hit.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The same for `bm25.wal`: a document indexed after an open that found a
/// torn tail is found after the next open.
#[test]
fn a_document_indexed_behind_a_torn_bm25_wal_tail_survives_the_next_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().to_path_buf();
    let collection =
        Collection::create(path.clone(), 4, DistanceMetric::Cosine).expect("test: create");
    collection
        .upsert([document(1, "alpha")])
        .expect("test: upsert");
    collection.flush_full().expect("test: BM25 snapshot");
    collection
        .upsert([document(2, "beta")])
        .expect("test: upsert");
    drop(collection);
    tear(&dir.path().join("bm25.wal"));

    let reopened = Collection::open(path.clone()).expect("test: reopen");
    reopened
        .upsert([document(3, "gamma")])
        .expect("test: acknowledged");
    drop(reopened);

    let again = Collection::open(path).expect("test: reopen");
    assert_eq!(found(&again, "beta"), vec![2]);
    assert_eq!(found(&again, "gamma"), vec![3], "read back from the WAL");
    assert_eq!(files_named(dir.path(), "bm25.wal.unreadable-").len(), 1);
}

fn sparse_point(id: u64, term: u32) -> Point {
    let mut sparse = BTreeMap::new();
    sparse.insert(String::new(), SparseVector::new(vec![(term, 1.0)]));
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

fn sparse_docs(collection: &Collection) -> u64 {
    collection
        .sparse_indexes()
        .read()
        .get("")
        .map_or(0, crate::index::sparse::SparseInvertedIndex::doc_count)
}

/// The same for a sparse index's WAL: a sparse vector stored after an open
/// that found a torn tail is loaded by the next open.
#[test]
fn a_sparse_vector_stored_behind_a_torn_wal_tail_survives_the_next_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().to_path_buf();
    let collection =
        Collection::create(path.clone(), 4, DistanceMetric::Cosine).expect("test: create");
    collection
        .upsert([sparse_point(1, 7)])
        .expect("test: upsert");
    drop(collection);
    tear(&dir.path().join("sparse.wal"));

    let reopened = Collection::open(path.clone()).expect("test: reopen");
    assert_eq!(sparse_docs(&reopened), 1);
    reopened
        .upsert([sparse_point(2, 8)])
        .expect("test: acknowledged");
    drop(reopened);

    let again = Collection::open(path).expect("test: reopen");
    assert_eq!(sparse_docs(&again), 2, "read back from the WAL");
    assert_eq!(files_named(dir.path(), "sparse.wal.unreadable-").len(), 1);
}

/// A flush publishes a sparse snapshot when the index changed since the
/// last one — when its WAL holds an entry — and not otherwise: the header
/// a compaction leaves in the WAL is no change.
#[test]
fn a_flush_with_no_sparse_change_publishes_no_new_sparse_snapshot() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    collection
        .upsert([sparse_point(1, 7)])
        .expect("test: upsert");
    collection.flush_full().expect("test: first snapshot");
    let manifest = dir.path().join("sparse.snapshot");
    let published = std::fs::read(&manifest).expect("test: manifest");

    collection.flush_full().expect("test: nothing changed");

    assert_eq!(
        std::fs::read(&manifest).expect("test: manifest"),
        published,
        "no new generation was published"
    );
}
