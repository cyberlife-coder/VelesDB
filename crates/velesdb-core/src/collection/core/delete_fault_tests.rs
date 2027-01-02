//! A delete that fails after it removed rows runs to its end: every later
//! step — the vector index, BM25, the secondary indexes, the sparse
//! indexes, the deferred stores, the histograms and the write generation —
//! still follows the rows removed, and the first error is returned once all
//! have run. One test per step that can fail once rows are gone, with the
//! fault injected in that step; a delete that removed nothing returns at its
//! first error with nothing changed.

use std::collections::BTreeMap;
use std::path::Path;

use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::PAYLOAD_LOG;
use crate::DistanceMetric;

const BM25_WAL: &str = "BM25 WAL";
const SPARSE_WAL: &str = "sparse WAL";

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create")
}

fn metadata(path: &Path) -> Collection {
    Collection::create_metadata_only(path.to_path_buf(), "m").expect("test: create")
}

/// Row `id`, with a text payload and a sparse vector; with a vector when
/// `embedded`.
fn row(id: u64, embedded: bool) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(7, 1.0)]))].into();
    let vector = if embedded {
        vec![0.1, 0.2, 0.3, 0.4]
    } else {
        Vec::new()
    };
    Point::with_sparse(
        id,
        vector,
        Some(serde_json::json!({ "title": "alpha" })),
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

fn in_vector_index(collection: &Collection, id: u64) -> bool {
    collection.storage.index.mappings.get_idx(id).is_some()
}

fn text_hit(collection: &Collection, id: u64) -> bool {
    collection
        .text_search("alpha", 5)
        .expect("test: text search")
        .iter()
        .any(|hit| hit.point.id == id)
}

/// Checks that `delete` of row 1 left no row, none of its sparse vectors,
/// and moved the generation.
fn assert_deletes_the_row(collection: &Collection, delete: impl FnOnce()) {
    let generation = collection.write_generation();
    delete();

    assert!(
        collection
            .get(&[1])
            .expect("test: read")
            .pop()
            .flatten()
            .is_none(),
        "the row is deleted"
    );
    assert_eq!(sparse_docs(collection), 0, "its sparse vectors with it");
    assert!(
        collection.write_generation() > generation,
        "the generation moved"
    );
}

/// Deletes row 1 while the BM25 WAL refuses the removal: no failure of the
/// delete, the index following the payloads at every open.
fn delete_unheard_by_the_bm25_wal(collection: &Collection) {
    let fsync = fault::fail_next_fsync(BM25_WAL);
    collection.delete(&[1]).expect("the row is deleted");
    drop(fsync);
    assert!(!text_hit(collection, 1), "nor in BM25");
}

/// A delete whose BM25 WAL refuses the removal has removed the row, from
/// the vector index, BM25 and the sparse index, and reports it done; the
/// next open does not bring its text back.
#[test]
fn a_delete_whose_bm25_wal_refuses_removes_the_row_from_every_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection.upsert([row(1, true)]).expect("test: row");

    assert_deletes_the_row(&collection, || delete_unheard_by_the_bm25_wal(&collection));
    assert!(!in_vector_index(&collection, 1), "nor in the vector index");
    drop(collection);
    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert_eq!(reopened.storage.text_index.len(), 0);
}

/// A delete whose payload store fails once the vector is removed has
/// removed the row of a vector collection: the vector index and the sparse
/// index follow it, and the generation moves. The payload it kept keeps its
/// BM25 document, as storage still holds it.
#[test]
fn a_delete_whose_payload_store_fails_removes_the_row_from_every_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection.upsert([row(1, true)]).expect("test: row");

    assert_deletes_the_row(&collection, || {
        let flush = fault::fail_next_flush_after(PAYLOAD_LOG, 0);
        collection.delete(&[1]).expect_err("the step failed");
        drop(flush);
    });
    assert!(!in_vector_index(&collection, 1), "nor in the vector index");
}

/// A delete whose sparse WAL refuses the removal has removed the row from
/// every other index — the vector index, BM25 — and moves the generation.
#[test]
fn a_delete_whose_sparse_wal_refuses_removes_the_row_from_every_other_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection.upsert([row(1, true)]).expect("test: row");
    let generation = collection.write_generation();

    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection.delete(&[1]).expect_err("the sparse WAL refused");
    drop(fsync);

    assert!(
        collection
            .get(&[1])
            .expect("test: read")
            .pop()
            .flatten()
            .is_none(),
        "deleted"
    );
    assert!(!in_vector_index(&collection, 1), "not in the vector index");
    assert!(!text_hit(&collection, 1), "nor in BM25");
    assert!(
        collection.write_generation() > generation,
        "the generation moved"
    );
}

/// The same on a metadata collection.
#[test]
fn a_metadata_delete_whose_bm25_wal_refuses_removes_the_row_from_every_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = metadata(dir.path());
    collection.upsert([row(1, false)]).expect("test: row");

    assert_deletes_the_row(&collection, || delete_unheard_by_the_bm25_wal(&collection));
}

/// A delete whose first store fails has removed nothing, and changes
/// nothing: the row, its BM25 document and its sparse vectors are kept.
#[test]
fn a_metadata_delete_whose_payload_store_fails_changes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = metadata(dir.path());
    collection.upsert([row(1, false)]).expect("test: row");

    let flush = fault::fail_next_flush_after(PAYLOAD_LOG, 0);
    collection
        .delete(&[1])
        .expect_err("the payload store failed");
    drop(flush);

    assert!(
        collection
            .get(&[1])
            .expect("test: read")
            .pop()
            .flatten()
            .is_some(),
        "kept"
    );
    assert!(text_hit(&collection, 1), "with its BM25 document");
    assert_eq!(sparse_docs(&collection), 1, "and its sparse vectors");
}
