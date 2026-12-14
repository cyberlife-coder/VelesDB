//! A row write that fails after its stores hold the rows: everything
//! derived from the rows follows them before the error is returned.

use std::collections::BTreeMap;
use std::path::Path;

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
