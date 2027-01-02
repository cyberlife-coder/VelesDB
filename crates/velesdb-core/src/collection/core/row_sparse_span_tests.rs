//! A row write's sparse vectors are written under the same node locks as
//! its rows, so a delete or another write of one of its ids lands wholly
//! before or wholly after it — the three orders of two operations on one id:
//!
//! - a delete, then a write (`delete_cascade_tests`);
//! - a write, then a delete: the row and its sparse vectors are both gone;
//! - a write, then a write: the row and its sparse vectors are both the
//!   last write's.
//!
//! Each order is pinned with the hook a row write fires once it released
//! its locks: the other operation runs there, on this thread, where it used
//! to fall between the row and its sparse vectors. Every kind of row write is
//! pinned — a vector row, a bulk write, a metadata row and a graph node
//! without an embedding — and what the index holds is read back after a
//! reopen too.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::write_hooks;
use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::point::Point;
use crate::DistanceMetric;

type Write = fn(&Collection, Point);

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create")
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

/// Row 1 carrying the sparse term `term`, with a vector or without one.
fn row(embedded: bool, term: u32) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(term, 1.0)]))].into();
    let vector = if embedded {
        vec![0.1, 0.2, 0.3, 0.4]
    } else {
        Vec::new()
    };
    Point::with_sparse(
        1,
        vector,
        Some(serde_json::json!({ "term": term })),
        Some(sparse),
    )
}

fn upsert(collection: &Collection, point: Point) {
    collection.upsert([point]).expect("test: upsert");
}

fn upsert_bulk(collection: &Collection, point: Point) {
    collection.upsert_bulk(&[point]).expect("test: bulk upsert");
}

/// The ids the default sparse index posts under `term`, rows or not.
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

/// A write of row 1, a delete of it in the write's window: neither the row
/// nor a posting of it is left, before and after a reopen.
fn a_delete_after_a_write_leaves_nothing(
    path: &Path,
    collection: Collection,
    row: Point,
    write: Write,
) {
    let collection = Arc::new(collection);
    let other = Arc::clone(&collection);
    let deleted = write_hooks::pause_after_row_write(move || {
        other.delete(&[1]).expect("test: the delete in the window");
    });
    write(&collection, row);
    drop(deleted);

    assert!(
        collection.get(&[1]).expect("test: read")[0].is_none(),
        "the delete came last"
    );
    assert_eq!(
        posted(&collection, 7),
        Vec::<u64>::new(),
        "no posting of the deleted row"
    );
    drop(collection);
    let reopened = Collection::open(path.to_path_buf()).expect("test: reopen");
    assert_eq!(
        posted(&reopened, 7),
        Vec::<u64>::new(),
        "nor after a reopen"
    );
}

/// Two writes of row 1, the second in the first's window: the row's
/// sparse vectors are the second's, before and after a reopen.
fn a_write_after_a_write_wins_whole(
    path: &Path,
    collection: Collection,
    embedded: bool,
    write: Write,
) {
    let collection = Arc::new(collection);
    let other = Arc::clone(&collection);
    let second = write_hooks::pause_after_row_write(move || write(&other, row(embedded, 9)));
    write(&collection, row(embedded, 7));
    drop(second);

    let held = |c: &Collection| (posted(c, 7), posted(c, 9));
    assert_eq!(
        held(&collection),
        (vec![], vec![1]),
        "the second write's sparse vectors"
    );
    drop(collection);
    let reopened = Collection::open(path.to_path_buf()).expect("test: reopen");
    assert_eq!(held(&reopened), (vec![], vec![1]), "and after a reopen");
}

#[test]
fn a_delete_after_a_vector_row_write_leaves_no_posting() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_delete_after_a_write_leaves_nothing(dir.path(), vectors(dir.path()), row(true, 7), upsert);
}

#[test]
fn a_delete_after_a_bulk_write_leaves_no_posting() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_delete_after_a_write_leaves_nothing(
        dir.path(),
        vectors(dir.path()),
        row(true, 7),
        upsert_bulk,
    );
}

#[test]
fn a_delete_after_a_metadata_row_write_leaves_no_posting() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_delete_after_a_write_leaves_nothing(dir.path(), metadata(dir.path()), row(false, 7), upsert);
}

#[test]
fn a_delete_after_a_graph_node_write_leaves_no_posting() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_delete_after_a_write_leaves_nothing(dir.path(), graph(dir.path()), row(false, 7), upsert);
}

#[test]
fn a_second_vector_row_write_wins_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_write_after_a_write_wins_whole(dir.path(), vectors(dir.path()), true, upsert);
}

#[test]
fn a_second_bulk_write_wins_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_write_after_a_write_wins_whole(dir.path(), vectors(dir.path()), true, upsert_bulk);
}

#[test]
fn a_second_metadata_row_write_wins_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_write_after_a_write_wins_whole(dir.path(), metadata(dir.path()), false, upsert);
}

#[test]
fn a_second_graph_node_write_wins_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    a_write_after_a_write_wins_whole(dir.path(), graph(dir.path()), false, upsert);
}
