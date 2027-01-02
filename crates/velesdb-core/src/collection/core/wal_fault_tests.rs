//! What a collection's WALs hold after a change that failed, with the
//! fault injected inside the append (`index::wal_framing::fault`): a
//! change that was reported failed is not replayed by the next open, and
//! a flush racing a change loses neither.

use std::collections::BTreeMap;
use std::path::Path;

use super::rows::AbsentFields;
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

/// An edge added once a flush wrote its edge snapshot, before the flush
/// drops from the edge WAL the entries the snapshot holds, is added at
/// once — the flush holds no lock an edge change takes while it writes the
/// snapshot — and is kept: the flush drops only the entries its snapshot
/// holds, and the next open replays the edge. The add runs on the flush's
/// thread, in its hook: an edge change that had to wait for the flush
/// would find the edge WAL's append lock taken, and fail the test there.
#[test]
fn an_edge_added_while_a_flush_writes_its_snapshot_is_added_at_once_and_kept() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.add_edge(edge(1, 1, 2)).expect("test: edge 1");
    let writer = graph.clone();

    let saved = super::flush::flush_hooks::on_edge_snapshot_saved(move || {
        let _waits = fault::on_contended(|| {
            panic!("the edge change waited for the flush's snapshot write");
        });
        writer.add_edge(edge(2, 2, 3)).expect("test: edge 2");
    });
    graph.flush().expect("test: flush");
    drop(saved);
    assert_eq!(graph.edge_count(), 2, "premise: both edges are stored");
    drop(graph);

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(
        reopened.edge_count(),
        2,
        "the edge added during the flush is read back"
    );
}

/// Rows 1 and 2 hold the sparse term 7 in the default index. A delete of
/// row 1 and a write of row 3 (term 9) made once a flush published its
/// sparse snapshot, before the flush drops from the sparse WAL the entries
/// the snapshot holds, complete at once — the flush holds neither the
/// sparse index lock nor the sparse WAL's append lock while it writes the
/// snapshot — and are kept: the flush drops only what its snapshot holds,
/// and the next open replays the rest. A WAL lock the delete or the write
/// finds taken fails the test, where waiting on it would hang it.
#[test]
fn a_delete_completes_while_a_flush_writes_a_sparse_snapshot() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .upsert([term_row(1, 7), term_row(2, 7)])
        .expect("test: rows");
    let other = collection.clone();

    let published = super::flush::flush_hooks::on_sparse_snapshot_published(move || {
        assert!(
            other.sparse_indexes().try_read().is_some(),
            "the flush holds the sparse indexes across its snapshot write"
        );
        let held = crate::index::wal_framing::fault::on_contended(|| {
            panic!("the flush holds a WAL's append lock across its snapshot write")
        });
        other.delete(&[1]).expect("test: delete");
        other.upsert([term_row(3, 9)]).expect("test: row 3");
        drop(held);
    });
    collection.flush().expect("test: flush");
    drop(published);
    assert_eq!(posted(&collection, 7), vec![2], "row 1 is deleted");
    assert_eq!(posted(&collection, 9), vec![3], "row 3 is written");
    drop(collection);

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(posted(&reopened, 7), vec![2], "the delete is read back");
    assert_eq!(posted(&reopened, 9), vec![3], "row 3 is read back");
}

fn term_row(id: u64, term: u32) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(term, 1.0)]))].into();
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

/// The ids the default sparse index posts under `term`.
fn posted(collection: &Collection, term: u32) -> Vec<u64> {
    let postings = collection
        .sparse_indexes()
        .read()
        .get("")
        .map(|index| index.get_all_postings(term));
    let mut ids: Vec<u64> = postings
        .unwrap_or_default()
        .iter()
        .map(|posting| posting.doc_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The BM25 change of a write that gives `id` the text `text`.
fn add_text(collection: &Collection, id: u64, text: &str) {
    collection.change_text_index(&collection.text_wal_shared(), &[(id, text.to_owned())], &[]);
}

/// A BM25 change whose WAL append fails leaves nothing in `bm25.wal`: the
/// index holds the change all the same, from the payloads it was made for,
/// and the WAL takes the next one.
#[test]
fn a_bm25_change_whose_wal_append_fails_leaves_the_wal_as_it_was() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("bm25.wal");
    let collection = vectors(dir.path());
    add_text(&collection, 1, "alpha");
    let acknowledged = len(&wal);
    assert!(acknowledged > 0, "premise: the WAL holds the change");

    let flush = fault::fail_next_flush_after(BM25_WAL, 5);
    add_text(&collection, 2, "beta");
    drop(flush);

    assert_eq!(len(&wal), acknowledged, "no fragment is left in the WAL");
    assert_eq!(collection.storage.text_index.len(), 2);
    add_text(&collection, 3, "gamma");
    assert!(len(&wal) > acknowledged, "the WAL takes appends");
    assert_eq!(collection.storage.text_index.len(), 3);
}

/// The same refusal on `bm25.wal`, ended by the flush that writes the BM25
/// snapshot and empties the WAL behind it (`flush.rs`). The rollback fault
/// stays armed across the flush: nothing is cut back, the file is emptied.
#[test]
fn a_bm25_wal_that_could_not_be_cut_back_takes_changes_again_after_a_flush() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("bm25.wal");
    let collection = vectors(dir.path());
    add_text(&collection, 1, "alpha");

    let rollbacks = fault::fail_rollbacks(BM25_WAL);
    let fsync = fault::fail_next_fsync(BM25_WAL);
    add_text(&collection, 2, "beta");
    drop(fsync);
    let refused = len(&wal);
    add_text(&collection, 3, "gamma");
    assert_eq!(len(&wal), refused, "the file may hold the failed append");

    collection
        .flush_full()
        .expect("test: snapshot, WAL emptied");
    assert_eq!(len(&wal), 0);
    add_text(&collection, 4, "delta");
    assert!(len(&wal) > 0, "an emptied WAL takes the change");
    drop(rollbacks);
    assert_eq!(collection.storage.text_index.len(), 4);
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
        .write_row_sparse([sparse_in(&["", "title"], 1)].iter(), AbsentFields::Replace)
        .expect("test: both indexes hold point 1");
    let (first, second) = (
        len(&collection.sparse_wal_path("")),
        len(&collection.sparse_wal_path("title")),
    );

    let fsync = fault::fail_fsync_after(SPARSE_WAL, 1);
    collection
        .write_row_sparse([sparse_in(&["", "title"], 2)].iter(), AbsentFields::Replace)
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
        .write_row_sparse([sparse_in(&[""], 1)].iter(), AbsentFields::Replace)
        .expect("test: point 1");

    let rollbacks = fault::fail_rollbacks(SPARSE_WAL);
    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .write_row_sparse([sparse_in(&[""], 2)].iter(), AbsentFields::Replace)
        .expect_err("the append failed");
    drop(fsync);
    let refused = collection
        .write_row_sparse([sparse_in(&[""], 2)].iter(), AbsentFields::Replace)
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");

    collection
        .flush_full()
        .expect("test: the compaction replaces the WAL");
    collection
        .write_row_sparse([sparse_in(&[""], 2)].iter(), AbsentFields::Replace)
        .expect("a replaced WAL holds nothing of the failed append");
    drop(rollbacks);
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(sparse_docs(&reopened, ""), 2);
}
