//! A collection whose logs 8.2.0 left torn with entries behind them opens,
//! with every row and edge behind the tears, and takes the next write. The
//! open used to fail for `edges.wal` and `bm25.wal`, and to set a sparse
//! index aside. `index/wal_legacy_tear_tests.rs` tears each log at every
//! length; here the three are torn at once, in the two kinds of collection
//! that have an edge log.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::{SparseInvertedIndex, SparseVector};
use crate::point::Point;
use crate::DistanceMetric;

/// `body` as 8.2.0 framed it.
fn framed(body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).expect("test: small");
    [&len.to_le_bytes()[..], body].concat()
}

fn edge(id: u64) -> GraphEdge {
    GraphEdge::new(id, 1, 2, "KNOWS").expect("test: an edge")
}

fn edge_added(id: u64) -> Vec<u8> {
    let json = serde_json::to_vec(&edge(id)).expect("test: json");
    framed(&[&[0x01][..], &json].concat())
}

/// A sparse upsert of `id`: one pair, term 5.
fn sparse_row(id: u64) -> Vec<u8> {
    let mut body = vec![0x01];
    body.extend_from_slice(&id.to_le_bytes());
    body.extend_from_slice(&1_u32.to_le_bytes());
    body.extend_from_slice(&5_u32.to_le_bytes());
    body.extend_from_slice(&1.0_f32.to_le_bytes());
    framed(&body)
}

fn text_row(id: u64, text: &str) -> Vec<u8> {
    let mut body = vec![0x01];
    body.extend_from_slice(&id.to_le_bytes());
    let len = u32::try_from(text.len()).expect("test: small");
    body.extend_from_slice(&len.to_le_bytes());
    body.extend_from_slice(text.as_bytes());
    framed(&body)
}

/// Row `id`: its text and its sparse vector.
fn row(id: u64) -> Point {
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(5, 1.0)]))]);
    let payload = json!({ "content": format!("alpha {id}") });
    Point::with_sparse(id, vec![1.0, 0.0], Some(payload), Some(sparse))
}

/// Puts an entry torn at nine bytes, then `behind`, in the log `name`.
fn tear(dir: &Path, name: &str, torn: &[u8], behind: &[u8]) {
    let wal = dir.join(name);
    let mut bytes = std::fs::read(&wal).unwrap_or_default();
    bytes.extend_from_slice(&torn[..9]);
    bytes.extend_from_slice(behind);
    std::fs::write(wal, bytes).expect("test: the log");
}

/// What the collection of `dir` shows once opened: its edges, the rows with
/// a sparse vector, the rows a text search finds.
fn shown(dir: &Path) -> (usize, usize, usize) {
    let opened = Collection::open(dir.to_path_buf()).expect("a torn entry fails no open");
    let sparse = opened
        .sparse_indexes()
        .read()
        .get("")
        .map(SparseInvertedIndex::doc_count);
    let text = opened.text_search("alpha", 10).expect("test: search");
    (
        opened.get_all_edges().len(),
        usize::try_from(sparse.expect("not set aside")).expect("test: small"),
        text.len(),
    )
}

fn assert_opens_whole(create: impl FnOnce(&Path) -> Collection) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = create(dir.path());
    collection.upsert([row(1), row(2)]).expect("test: rows");
    collection.add_edge(edge(1)).expect("test: edge 1");
    collection.flush_full().expect("test: flush");
    drop(collection);
    tear(dir.path(), "edges.wal", &edge_added(2), &edge_added(3));
    tear(dir.path(), "sparse.wal", &sparse_row(1), &sparse_row(2));
    tear(
        dir.path(),
        "bm25.wal",
        &text_row(1, "other"),
        &text_row(2, "alpha 2"),
    );

    assert_eq!(shown(dir.path()), (2, 2, 2));

    let opened = Collection::open(dir.path().to_path_buf()).expect("test: open again");
    opened.add_edge(edge(4)).expect("test: edge 4");
    opened.upsert([row(3)]).expect("test: row 3");
    drop(opened);
    assert_eq!(shown(dir.path()), (3, 3, 3), "with what was written since");
}

#[test]
fn a_vector_collection_opens_with_what_is_behind_the_tears() {
    assert_opens_whole(|dir| {
        Collection::create(dir.to_path_buf(), 2, DistanceMetric::Cosine).expect("test: create")
    });
}

#[test]
fn a_graph_opens_with_what_is_behind_the_tears() {
    assert_opens_whole(|dir| {
        let schema = GraphSchema::schemaless();
        let metric = DistanceMetric::Cosine;
        Collection::create_graph_collection(dir.to_path_buf(), "kg", schema, Some(2), metric)
            .expect("test: graph")
    });
}
