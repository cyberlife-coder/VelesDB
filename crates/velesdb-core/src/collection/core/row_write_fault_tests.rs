//! A row write that fails after its stores hold the rows: everything
//! derived from the rows follows them before the error is returned.

use std::collections::BTreeMap;
use std::path::Path;

use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::DistanceMetric;

const BM25_WAL: &str = "BM25 WAL";
const SPARSE_WAL: &str = "sparse WAL";

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create")
}

/// Point `id`, with a text payload and a sparse vector.
fn point(id: u64, title: &str) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(7, 1.0)]))].into();
    Point::with_sparse(
        id,
        vec![0.1, 0.2, 0.3, 0.4],
        Some(serde_json::json!({ "title": title })),
        Some(sparse),
    )
}

fn sparse_docs(collection: &Collection) -> u64 {
    collection
        .sparse_indexes()
        .read()
        .get("")
        .map_or(0, crate::index::sparse::SparseInvertedIndex::doc_count)
}

fn stored_title(collection: &Collection, id: u64) -> Option<serde_json::Value> {
    let point = collection.get(&[id]).pop().flatten()?;
    point.payload?.get("title").cloned()
}

/// An `upsert` whose BM25 WAL refuses the text of its payloads has stored
/// its rows. It is reported failed, and the rows are indexed as what they
/// are: in the vector index, in their sparse index, the write generation
/// moved. It used to return at the refusal, and the stored point was in
/// neither index until the collection was opened again.
#[test]
fn an_upsert_whose_bm25_wal_refuses_indexes_the_rows_it_stored() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    let generation = collection.write_generation();

    let fsync = fault::fail_next_fsync(BM25_WAL);
    collection
        .upsert([point(1, "alpha")])
        .expect_err("the BM25 WAL refused the text");
    drop(fsync);

    assert_eq!(
        stored_title(&collection, 1),
        Some(serde_json::json!("alpha")),
        "premise: the row is stored"
    );
    assert!(
        collection.storage.index.mappings.get_idx(1).is_some(),
        "in the vector index"
    );
    assert_eq!(sparse_docs(&collection), 1, "in its sparse index");
    assert!(
        collection.write_generation() > generation,
        "the generation moved"
    );
}

/// An `upsert` whose sparse WAL refuses its sparse vectors has stored its
/// rows too: the write generation moves, so nothing cached before the
/// write is served over them.
#[test]
fn an_upsert_whose_sparse_wal_refuses_still_moves_the_generation() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .upsert([point(1, "alpha")])
        .expect("test: upsert");
    let generation = collection.write_generation();

    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .upsert([point(1, "beta")])
        .expect_err("the sparse WAL refused the vector");
    drop(fsync);

    assert_eq!(
        stored_title(&collection, 1),
        Some(serde_json::json!("beta")),
        "premise: the row is stored"
    );
    assert!(
        collection.write_generation() > generation,
        "the generation moved"
    );
}

fn metadata(path: &Path) -> Collection {
    Collection::create_metadata_only(path.to_path_buf(), "m").expect("test: create")
}

fn graph(path: &Path) -> Collection {
    Collection::create_graph_collection(
        path.to_path_buf(),
        "g",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: create")
}

/// [`point`] without its vector: a metadata row, or a graph node without
/// an embedding.
fn row(id: u64, title: &str) -> Point {
    Point {
        vector: Vec::new(),
        ..point(id, title)
    }
}

/// An upsert of rows without a vector — a metadata collection's, a graph's
/// nodes without an embedding — whose BM25 WAL refuses their text has
/// stored them, and stores their sparse vectors as a vector row's write
/// does: it used to return at the refusal with the rows stored and their
/// sparse vectors in no index.
#[test]
fn an_upsert_of_payload_rows_whose_bm25_wal_refuses_stores_their_sparse_vectors() {
    for create in [metadata, graph] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let collection = create(dir.path());

        let fsync = fault::fail_next_fsync(BM25_WAL);
        collection
            .upsert([row(1, "alpha")])
            .expect_err("the BM25 WAL refused the text");
        drop(fsync);

        assert_eq!(
            stored_title(&collection, 1),
            Some(serde_json::json!("alpha")),
            "premise: the row is stored"
        );
        assert_eq!(sparse_docs(&collection), 1, "in its sparse index");
    }
}

/// A node written again without sparse vectors, by an upsert whose BM25
/// WAL refuses its text, is left without the ones it had: an upsert
/// replaces a row, and the node it stored carries none.
#[test]
fn a_node_upserted_again_without_sparse_vectors_loses_them_whatever_bm25_answered() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = graph(dir.path());
    graph.upsert([row(1, "alpha")]).expect("test: the node");

    let fsync = fault::fail_next_fsync(BM25_WAL);
    let again = Point {
        sparse_vectors: None,
        ..row(1, "beta")
    };
    graph
        .upsert([again])
        .expect_err("the BM25 WAL refused the text");
    drop(fsync);

    assert_eq!(
        stored_title(&graph, 1),
        Some(serde_json::json!("beta")),
        "premise: the node is stored again"
    );
    assert_eq!(sparse_docs(&graph), 0, "without the sparse vectors it had");
}

/// A graph's batch mixing a node with an embedding and one without is
/// written whole when the embedded half fails after it stored its rows:
/// the node without an embedding is stored and indexed too, and the error
/// is returned at the end. It used to return at the embedded half's
/// refusal, and the other node was never written.
#[test]
fn a_graph_batch_whose_embedded_half_fails_still_writes_its_other_nodes() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        dir.path().to_path_buf(),
        "g",
        GraphSchema::schemaless(),
        Some(4),
        DistanceMetric::Cosine,
    )
    .expect("test: create");

    let fsync = fault::fail_next_fsync(BM25_WAL);
    graph
        .upsert([point(1, "alpha"), row(2, "beta")])
        .expect_err("the BM25 WAL refused the embedded node's text");
    drop(fsync);

    assert_eq!(
        stored_title(&graph, 2),
        Some(serde_json::json!("beta")),
        "the node without an embedding is stored"
    );
    assert_eq!(sparse_docs(&graph), 2, "both nodes are in the sparse index");
    let hits = graph.text_search("beta", 5).expect("test: text search");
    assert!(
        hits.iter().any(|hit| hit.point.id == 2),
        "and its text is in the BM25 index"
    );
}

/// A bulk write whose BM25 WAL refuses the text of its payloads has stored
/// its rows: they are indexed — vector index, sparse index, generation —
/// before the refusal is returned, as an `upsert` indexes them.
#[test]
fn a_bulk_write_whose_bm25_wal_refuses_indexes_the_rows_it_stored() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    let generation = collection.write_generation();

    let fsync = fault::fail_next_fsync(BM25_WAL);
    collection
        .upsert_bulk(&[point(1, "alpha")])
        .expect_err("the BM25 WAL refused the text");
    drop(fsync);

    assert_eq!(sparse_docs(&collection), 1, "in its sparse index");
    assert!(
        collection.write_generation() > generation,
        "the generation moved"
    );
}
