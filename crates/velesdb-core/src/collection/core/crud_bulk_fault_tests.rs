//! A bulk write that fails after its stores hold the points: everything
//! derived from the points follows them before the error is returned.

use super::crud_bulk_tests::{
    builder_pending, first_hit, points, slots_and_nodes, v2_collection, DIM, HOLD_ALL,
};
use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;

fn with_a_sparse_vector(points: Vec<Point>) -> Vec<Point> {
    let sparse = crate::index::sparse::SparseVector::new(vec![(1, 1.0)]);
    points
        .into_iter()
        .map(|mut p| {
            p.sparse_vectors = Some([("title".to_string(), sparse.clone())].into());
            p
        })
        .collect()
}

fn sparse_docs(coll: &Collection, name: &str) -> u64 {
    let indexes = coll.query.sparse_indexes.read();
    indexes
        .get(name)
        .map_or(0, crate::index::sparse::SparseInvertedIndex::doc_count)
}

/// An `upsert_bulk` whose vectors cannot be placed in the arena has stored
/// its points all the same. It is reported failed, and the points are
/// indexed as what they are — stored: queued for the builder to place,
/// found by search, in their sparse index, the write generation moved. It
/// used to return the placement's error at once, which left stored points
/// that no search found until the collection was opened again.
#[test]
fn an_upsert_bulk_whose_placement_fails_indexes_the_points_it_stored() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let coll = v2_collection(dir.path().join("v2"), HOLD_ALL);
    let generation = coll.write_generation();

    let refused = super::write_hooks::refuse_next_placement();
    coll.upsert_bulk(&with_a_sparse_vector(points(0..20)))
        .expect_err("the placement failed");
    drop(refused);

    assert_eq!(coll.len(), 20, "premise: the points are stored");
    assert_eq!(
        builder_pending(&coll),
        (0..20).collect::<Vec<u64>>(),
        "queued for the builder"
    );
    assert_eq!(first_hit(&coll, 3), Some(3), "found by search");
    assert_eq!(sparse_docs(&coll, "title"), 20, "in their sparse index");
    assert!(coll.write_generation() > generation, "the generation moved");

    coll.flush().expect("test: flush drains the builder");
    assert_eq!(slots_and_nodes(&coll), (20, 20), "placed and linked once");
    assert_eq!(first_hit(&coll, 3), Some(3));
}

/// An `upsert_bulk` whose sparse WAL refuses the batch is reported failed
/// with its points stored: the write generation moves, so no plan cached
/// before the write is served over them.
#[test]
fn an_upsert_bulk_whose_sparse_batch_is_refused_still_moves_the_generation() {
    let dir = tempfile::tempdir().expect("test: temp dir");
    let coll = Collection::create(dir.path().join("c"), DIM, DistanceMetric::Euclidean)
        .expect("test: create");
    let generation = coll.write_generation();

    let fsync = crate::index::wal_framing::fault::fail_next_fsync("sparse WAL");
    coll.upsert_bulk(&with_a_sparse_vector(points(0..4)))
        .expect_err("the sparse WAL refused the batch");
    drop(fsync);

    assert_eq!(coll.len(), 4, "premise: the points are stored");
    assert!(coll.write_generation() > generation, "the generation moved");
}
