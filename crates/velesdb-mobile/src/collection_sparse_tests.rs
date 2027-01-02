//! Tests for `collection_sparse` — the sparse leaves of `VelesCollection`.

use tempfile::TempDir;

use crate::types::{DistanceMetric, VelesError, VelesPoint, VelesSparseVector};
use crate::VelesDatabase;

const UNPAIRED: &str = "sparse vector has 3 indices but 1 values";

fn unpaired() -> VelesSparseVector {
    VelesSparseVector {
        indices: vec![1, 2, 3],
        values: vec![0.5],
    }
}

fn message(err: &VelesError) -> String {
    err.to_string()
}

/// A point read from a collection is whole: upserted again, it keeps the
/// sparse vectors it stores.
#[test]
fn a_point_read_and_upserted_again_keeps_its_sparse_vectors() {
    let tmp = TempDir::new().expect("test: tempdir");
    let db = VelesDatabase::open(tmp.path().to_str().expect("test: utf8").to_string())
        .expect("test: open");
    db.create_collection("sparse".to_string(), 2, DistanceMetric::Cosine)
        .expect("test: create");
    let col = db
        .get_collection("sparse".to_string())
        .expect("test: get")
        .expect("test: exists");
    let vector = |term| VelesSparseVector {
        indices: vec![term],
        values: vec![0.5],
    };
    let point = VelesPoint {
        id: 1,
        vector: vec![1.0, 0.0],
        payload: None,
        sparse_vectors: Some([("title".to_string(), vector(3))].into()),
    };
    col.upsert_with_sparse(point, vector(7))
        .expect("test: upsert");

    for _ in 0..2 {
        let read = col.get_by_id(1).expect("test: get").expect("test: stored");
        let named = read.sparse_vectors.as_ref().expect("its sparse vectors");
        assert_eq!(named.len(), 2);
        assert_eq!(named[""].indices, vec![7]);
        assert_eq!(named["title"].indices, vec![3]);
        col.upsert(read).expect("test: upsert what was read");
    }
}

#[test]
fn unpaired_sparse_arrays_are_refused_not_truncated() {
    let tmp = TempDir::new().expect("test: tempdir");
    let db = VelesDatabase::open(tmp.path().to_str().expect("test: utf8").to_string())
        .expect("test: open");
    db.create_collection("sparse".to_string(), 2, DistanceMetric::Cosine)
        .expect("test: create");
    let col = db
        .get_collection("sparse".to_string())
        .expect("test: get")
        .expect("test: exists");

    let upsert = col.upsert_with_sparse(
        VelesPoint {
            id: 1,
            vector: vec![1.0, 0.0],
            payload: None,
            sparse_vectors: None,
        },
        unpaired(),
    );
    let err = upsert.expect_err("three indices, one value: refused");
    assert!(message(&err).contains(UNPAIRED), "{err:?}");
    assert_eq!(col.count().expect("test: count"), 0, "nothing was stored");

    let search = col.sparse_search(unpaired(), 3, None);
    let err = search.expect_err("an unpaired query: refused");
    assert!(message(&err).contains(UNPAIRED), "{err:?}");
}
