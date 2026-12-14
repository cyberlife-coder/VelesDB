//! What a collection's WALs hold after a change that failed, with the
//! fault injected inside the append (`index::wal_framing::fault`): a
//! change that was reported failed is not replayed by the next open, and
//! a flush racing a change loses neither.

use std::collections::BTreeMap;
use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::DistanceMetric;

const EDGE_WAL: &str = "Edge WAL";
const BM25_WAL: &str = "BM25 WAL";
const SPARSE_WAL: &str = "sparse WAL";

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

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create")
}

fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

/// An edge whose WAL append fails — here at the fsync, its entry whole in
/// the file — is refused, applied nowhere, and not replayed: the entry is
/// cut back off the file before the error is returned.
#[test]
fn an_edge_whose_wal_append_fails_is_not_replayed_by_the_next_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("edges.wal");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    let acknowledged = len(&wal);

    let fsync = fault::fail_next_fsync(EDGE_WAL);
    graph
        .add_edge(edge(2, 2, 3))
        .expect_err("the append failed");
    drop(fsync);

    assert_eq!(graph.edge_count(), 1, "nothing was applied");
    assert_eq!(len(&wal), acknowledged, "nothing is left in the WAL");
    graph
        .add_edge(edge(3, 3, 4))
        .expect("the WAL takes appends");
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    let mut ids: Vec<u64> = reopened.get_all_edges().iter().map(GraphEdge::id).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3]);
}

/// An edge WAL that holds what a failed append left, and could not be cut
/// back, refuses edges — an entry behind those bytes would be cut off with
/// them by the next open — until a flush empties it behind a snapshot.
#[test]
fn an_edge_wal_that_could_not_be_cut_back_takes_edges_again_after_a_flush() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");

    let rollbacks = fault::fail_rollbacks(EDGE_WAL);
    let fsync = fault::fail_next_fsync(EDGE_WAL);
    graph
        .add_edge(edge(2, 2, 3))
        .expect_err("the append failed");
    drop(fsync);
    let refused = graph
        .add_edge(edge(2, 2, 3))
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");

    graph.flush().expect("test: snapshot, WAL emptied");
    graph
        .add_edge(edge(2, 2, 3))
        .expect("an emptied WAL holds nothing of the failed append");
    drop(rollbacks);
    drop(graph);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(reopened.edge_count(), 2);
}

/// An edge added while a flush is between writing its edge snapshot and
/// emptying the edge WAL is in neither: the flush holds the WAL's append
/// lock across both, so the edge is appended after the WAL is emptied.
#[test]
fn a_flush_does_not_lose_an_edge_added_while_it_writes_its_snapshot() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    let writer = graph.clone();
    let (added_tx, added_rx) = std::sync::mpsc::channel();

    let saved = super::flush::flush_hooks::on_edge_snapshot_saved(move || {
        let adding = std::thread::spawn(move || {
            writer.add_edge(edge(2, 2, 3)).expect("test: edge 2");
            added_tx.send(()).expect("test: added");
        });
        // Long enough for an edge the flush does not hold off to land.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while !adding.is_finished() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
    });
    graph.flush().expect("test: flush");
    drop(saved);
    added_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the edge was added once the flush let go");
    drop(graph);

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(
        reopened.edge_count(),
        2,
        "the acknowledged edge is read back"
    );
}

/// A BM25 change whose WAL append fails leaves nothing in `bm25.wal`: the
/// index was not changed, and the next open replays nothing of it.
#[test]
fn a_bm25_change_whose_wal_append_fails_leaves_the_wal_as_it_was() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("bm25.wal");
    let collection = vectors(dir.path());
    collection
        .change_text_index(&[(1, "alpha".to_owned())], &[])
        .expect("test: indexed");
    let acknowledged = len(&wal);

    let flush = fault::fail_next_flush_after(BM25_WAL, 5);
    collection
        .change_text_index(&[(2, "beta".to_owned())], &[])
        .expect_err("the append failed");
    drop(flush);

    assert_eq!(len(&wal), acknowledged, "no fragment is left in the WAL");
    collection
        .change_text_index(&[(3, "gamma".to_owned())], &[])
        .expect("the WAL takes appends");
    assert_eq!(collection.storage.text_index.len(), 2);
}

/// The same refusal on `bm25.wal`, ended by the flush that writes the BM25
/// snapshot and empties the WAL behind it (`flush.rs`). The rollback fault
/// stays armed across the flush: nothing is cut back, the file is emptied.
#[test]
fn a_bm25_wal_that_could_not_be_cut_back_takes_changes_again_after_a_flush() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .change_text_index(&[(1, "alpha".to_owned())], &[])
        .expect("test: indexed");

    let rollbacks = fault::fail_rollbacks(BM25_WAL);
    let fsync = fault::fail_next_fsync(BM25_WAL);
    collection
        .change_text_index(&[(2, "beta".to_owned())], &[])
        .expect_err("the append failed");
    drop(fsync);
    let refused = collection
        .change_text_index(&[(2, "beta".to_owned())], &[])
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");

    collection
        .flush_full()
        .expect("test: snapshot, WAL emptied");
    collection
        .change_text_index(&[(2, "beta".to_owned())], &[])
        .expect("an emptied WAL holds nothing of the failed append");
    drop(rollbacks);
    assert_eq!(collection.storage.text_index.len(), 2);
}

fn sparse_in(names: &[&str], id: u64) -> Point {
    let sparse: BTreeMap<String, SparseVector> = names
        .iter()
        .map(|name| ((*name).to_owned(), SparseVector::new(vec![(7, 1.0)])))
        .collect();
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

fn sparse_docs(collection: &Collection, name: &str) -> u64 {
    collection
        .sparse_indexes()
        .read()
        .get(name)
        .map_or(0, crate::index::sparse::SparseInvertedIndex::doc_count)
}

/// A write that stores sparse vectors in two indexes appends to two WALs.
/// When the second refuses, the write fails and applies nothing — so the
/// entry the first WAL took is taken back off it: left there, the next
/// open would load the point into one index of the two.
#[test]
fn a_sparse_batch_one_wal_refuses_is_taken_back_off_the_others() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .apply_sparse_batch_upsert(&[sparse_in(&["", "title"], 1)])
        .expect("test: both indexes hold point 1");
    let (first, second) = (
        len(&collection.sparse_wal_path("")),
        len(&collection.sparse_wal_path("title")),
    );

    let fsync = fault::fail_fsync_after(SPARSE_WAL, 1);
    collection
        .apply_sparse_batch_upsert(&[sparse_in(&["", "title"], 2)])
        .expect_err("the second WAL refused");
    drop(fsync);

    assert_eq!(len(&collection.sparse_wal_path("")), first, "taken back");
    assert_eq!(len(&collection.sparse_wal_path("title")), second);
    assert_eq!(sparse_docs(&collection, ""), 1, "nothing was applied");
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(sparse_docs(&reopened, ""), 1);
    assert_eq!(sparse_docs(&reopened, "title"), 1);
}

/// The refusal of a sparse WAL is ended by the flush that compacts the
/// index: the compaction replaces the WAL (`reset_wal` in
/// `index/sparse/persistence_wal.rs`), and the file that replaced it holds
/// nothing of the failed append. The rollback fault stays armed across
/// the flush: nothing is cut back, the file is replaced.
#[test]
fn a_sparse_wal_that_could_not_be_cut_back_takes_vectors_again_after_a_flush() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .apply_sparse_batch_upsert(&[sparse_in(&[""], 1)])
        .expect("test: point 1");

    let rollbacks = fault::fail_rollbacks(SPARSE_WAL);
    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .apply_sparse_batch_upsert(&[sparse_in(&[""], 2)])
        .expect_err("the append failed");
    drop(fsync);
    let refused = collection
        .apply_sparse_batch_upsert(&[sparse_in(&[""], 2)])
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");

    collection
        .flush_full()
        .expect("test: the compaction replaces the WAL");
    collection
        .apply_sparse_batch_upsert(&[sparse_in(&[""], 2)])
        .expect("a replaced WAL holds nothing of the failed append");
    drop(rollbacks);
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(sparse_docs(&reopened, ""), 2);
}
