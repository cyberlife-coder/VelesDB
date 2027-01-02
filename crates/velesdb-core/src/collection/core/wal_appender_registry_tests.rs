//! One append lock per WAL file, whoever appends to it: a collection at
//! runtime, its open, or the sparse persistence functions that take only a
//! path (`index::wal_appender::appender_for`). What a fault left unsettled
//! in a file — bytes of a failed append that could not be cut back — is
//! remembered by that one lock, so every writer of the file refuses to
//! append behind them until it is settled.

use std::collections::BTreeMap;
use std::path::Path;

use super::rows::AbsentFields;
use crate::collection::types::Collection;
use crate::index::sparse::persistence;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::DistanceMetric;

const SPARSE_WAL: &str = "sparse WAL";

fn vectors(path: &Path) -> Collection {
    Collection::create(path.to_path_buf(), 4, DistanceMetric::Cosine).expect("test: create")
}

fn sparse_row(id: u64) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(7, 1.0)]))].into();
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

fn posting() -> SparseVector {
    SparseVector::new(vec![(7, 1.0)])
}

/// A sparse WAL a collection could not cut back after a failed append
/// refuses an append through the path-only functions too: they appended
/// under a lock of their own, which knew nothing of the bytes behind the
/// file's acknowledged entries, and wrote behind them.
#[test]
fn a_sparse_wal_left_unsettled_by_a_collection_refuses_a_path_only_append() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .write_row_sparse([sparse_row(1)].iter(), AbsentFields::Replace)
        .expect("test: point 1");
    let wal = persistence::wal_path_for_name(dir.path(), "");

    let rollbacks = fault::fail_rollbacks(SPARSE_WAL);
    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .write_row_sparse([sparse_row(2)].iter(), AbsentFields::Replace)
        .expect_err("the append failed");
    drop(fsync);

    let refused = persistence::wal_append_upsert(&wal, 3, &posting())
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");
    drop(rollbacks);
}

/// The other way round: a sparse WAL a path-only append could not cut back
/// refuses the collection's next sparse change.
#[test]
fn a_sparse_wal_left_unsettled_by_a_path_only_append_refuses_the_collection() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = vectors(dir.path());
    collection
        .write_row_sparse([sparse_row(1)].iter(), AbsentFields::Replace)
        .expect("test: point 1");
    let wal = persistence::wal_path_for_name(dir.path(), "");

    let rollbacks = fault::fail_rollbacks(SPARSE_WAL);
    let fsync = fault::fail_next_fsync(SPARSE_WAL);
    persistence::wal_append_upsert(&wal, 2, &posting()).expect_err("the append failed");
    drop(fsync);

    let refused = collection
        .write_row_sparse([sparse_row(3)].iter(), AbsentFields::Replace)
        .expect_err("the file may hold the failed append");
    assert!(refused.to_string().contains("refuses appends"), "{refused}");
    drop(rollbacks);
}
