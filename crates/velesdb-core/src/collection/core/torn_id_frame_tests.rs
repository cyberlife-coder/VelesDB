//! Every entry of a collection's length-framed WALs that carries an id —
//! an edge remove and a node's edges remove (`edges.wal`), a document add
//! and remove (`bm25.wal`), a sparse upsert and delete (a sparse index's
//! WAL) — torn by a crash after its first id byte reached the disk, is not
//! read as an entry of another id: its frame fails its CRC, and the open
//! cuts it off. A frame without a CRC read the bytes left of
//! `remove(261)` as `remove(5)`. A WAL an earlier version wrote, without
//! CRCs, still opens, and takes frames with one behind its own.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::point::Point;
use crate::DistanceMetric;

fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

/// Zeros the bytes of `wal` from `from` to its end, as a crash leaves an
/// append whose length and first bytes reached the disk.
fn zero_from(wal: &Path, from: u64) {
    let mut bytes = std::fs::read(wal).expect("test: the WAL");
    let from = usize::try_from(from).expect("test: small");
    assert!(from < bytes.len(), "test: something was appended");
    bytes[from..].fill(0);
    std::fs::write(wal, bytes).expect("test: write");
}

/// Runs `write`, which appends one entry for an id whose low byte is 5 to
/// `wal`, and tears what it appended behind its opcode and that byte.
fn torn(wal: &Path, write: impl FnOnce()) {
    let before = len(wal);
    write();
    // The length prefix, the opcode, the id's low byte.
    zero_from(wal, before + 4 + 1 + 1);
}

fn reopen(dir: &Path) -> Collection {
    Collection::open(dir.to_path_buf()).unwrap_or_else(|e| panic!("a torn tail fails no open: {e}"))
}

fn graph(dir: &Path) -> Collection {
    let graph = Collection::create_graph_collection(
        dir.to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in [1, 2, 5, 261] {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
}

fn edge(id: u64, source: u64) -> GraphEdge {
    GraphEdge::new(id, source, 1, "R").expect("test: edge")
}

fn edge_ids(collection: &Collection) -> Vec<u64> {
    let mut ids: Vec<u64> = collection
        .get_all_edges()
        .iter()
        .map(GraphEdge::id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_torn_edge_remove_removes_no_other_edge() {
    for id in [261, 4_294_967_301] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let collection = graph(dir.path());
        collection.add_edge(edge(5, 1)).expect("test: edge 5");
        collection
            .add_edge(edge(id, 2))
            .expect("test: the other edge");
        let wal = dir.path().join("edges.wal");

        torn(&wal, || assert!(collection.remove_edge(id)));
        drop(collection);

        assert_eq!(edge_ids(&reopen(dir.path())), [5, id], "remove({id}) torn");
    }
}

#[test]
fn a_torn_node_edges_remove_removes_no_edge_of_another_node() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = graph(dir.path());
    collection
        .add_edge(edge(10, 5))
        .expect("test: an edge of node 5");
    collection
        .add_edge(edge(11, 261))
        .expect("test: an edge of node 261");
    let wal = dir.path().join("edges.wal");

    torn(&wal, || {
        collection.delete(&[261]).expect("test: delete node 261");
    });
    drop(collection);

    assert!(
        edge_ids(&reopen(dir.path())).contains(&10),
        "node 5's edge is kept"
    );
}

/// An edge remove of an id whose high bytes are zeros, whole: replayed.
#[test]
fn an_edge_remove_of_an_id_ending_in_zero_bytes_is_replayed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = graph(dir.path());
    collection.add_edge(edge(5, 1)).expect("test: edge 5");
    collection.add_edge(edge(256, 2)).expect("test: edge 256");

    assert!(collection.remove_edge(256));
    drop(collection);

    assert_eq!(edge_ids(&reopen(dir.path())), [5]);
}

/// An `edges.wal` an earlier version wrote — frames without a CRC — opens,
/// and the frames appended behind its own are read too.
#[test]
fn an_edge_wal_without_crcs_opens_and_takes_frames_with_them() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(graph(dir.path()));
    let mut add = vec![0x01];
    add.extend_from_slice(br#"{"id":7,"source":1,"target":2,"label":"R","properties":{}}"#);
    let mut legacy = u32::try_from(add.len())
        .expect("test: small")
        .to_le_bytes()
        .to_vec();
    legacy.extend_from_slice(&add);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.path().join("edges.wal"))
        .and_then(|mut wal| wal.write_all(&legacy))
        .expect("test: an earlier version's WAL");

    let opened = reopen(dir.path());
    assert_eq!(edge_ids(&opened), [7], "its entry is read");
    opened
        .add_edge(edge(8, 5))
        .expect("test: a frame with a CRC behind it");
    drop(opened);

    assert_eq!(edge_ids(&reopen(dir.path())), [7, 8]);
}

fn document(id: u64, text: &str) -> Point {
    Point::new(
        id,
        vec![0.1, 0.2, 0.3, 0.4],
        Some(serde_json::json!({ "content": text })),
    )
}

/// A vector collection holding document 5, "alpha", in its BM25 snapshot.
fn documents(dir: &Path) -> Collection {
    let collection =
        Collection::create(dir.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create");
    collection
        .upsert([document(5, "alpha")])
        .expect("test: upsert");
    collection.flush_full().expect("test: BM25 snapshot");
    collection
}

fn finds_alpha_in_5(collection: &Collection) -> bool {
    let found = collection.text_search("alpha", 5).expect("test: search");
    found.iter().any(|r| r.point.id == 5)
}

#[test]
fn a_torn_document_add_or_remove_changes_no_other_document() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = documents(dir.path());
    let wal = dir.path().join("bm25.wal");
    torn(&wal, || {
        collection
            .upsert([document(261, "beta")])
            .expect("test: add 261");
    });
    drop(collection);
    assert!(finds_alpha_in_5(&reopen(dir.path())), "add(261) torn");

    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = documents(dir.path());
    collection
        .upsert([document(261, "beta")])
        .expect("test: add 261");
    torn(&wal_of(dir.path(), "bm25.wal"), || {
        collection.delete(&[261]).expect("test: remove 261");
    });
    drop(collection);
    assert!(finds_alpha_in_5(&reopen(dir.path())), "remove(261) torn");
}

fn wal_of(dir: &Path, name: &str) -> std::path::PathBuf {
    dir.join(name)
}

fn sparse_point(id: u64, term: u32) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(term, 1.0)]))].into();
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

/// Whether the default sparse index holds document 5 under term 7.
fn holds_5_under_7(collection: &Collection) -> bool {
    let indexes = collection.sparse_indexes().read();
    let held = indexes
        .get("")
        .expect("the index is not moved aside")
        .get_all_postings(7)
        .iter()
        .any(|p| p.doc_id == 5);
    drop(indexes);
    held
}

#[test]
fn a_torn_sparse_upsert_or_delete_changes_no_other_point() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    collection.upsert([sparse_point(5, 7)]).expect("test: 5");
    torn(&wal_of(dir.path(), "sparse.wal"), || {
        collection
            .upsert([sparse_point(261, 9)])
            .expect("test: 261");
    });
    drop(collection);
    assert!(holds_5_under_7(&reopen(dir.path())), "upsert(261) torn");

    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    collection
        .upsert([sparse_point(5, 7), sparse_point(261, 9)])
        .expect("test: 5 and 261");
    torn(&wal_of(dir.path(), "sparse.wal"), || {
        collection.delete(&[261]).expect("test: delete 261");
    });
    drop(collection);
    assert!(holds_5_under_7(&reopen(dir.path())), "delete(261) torn");
}
