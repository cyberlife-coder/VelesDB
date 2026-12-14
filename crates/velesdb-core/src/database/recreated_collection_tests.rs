//! What a create leaves when it fails, and what a name is once its
//! collection is deleted.

use super::Database;
use crate::distance::DistanceMetric;

/// A create that fails after it made the collection's directory removes
/// the directory it left empty: the name is free, not taken by nothing.
#[test]
fn a_create_that_fails_leaves_no_directory() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");

    let failed = db.create_vector_collection("docs", 0, DistanceMetric::Cosine);

    assert!(failed.is_err(), "test: a dimension of zero is refused");
    assert!(!dir.path().join("docs").exists());
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("the name is free");
}

/// A collection deleted and created again is a new one, in the registry
/// and on disk, in this process and the next.
#[test]
fn a_collection_created_again_after_a_delete_is_a_new_one() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: collection");
    db.delete_collection("docs").expect("test: delete");

    db.create_metadata_collection("docs")
        .expect("the name is free");

    assert!(db.get_metadata_collection("docs").is_some());
    assert!(db.get_vector_collection("docs").is_none());
    drop(db);
    let reopened = Database::open(dir.path()).expect("test: reopen");
    assert!(reopened.get_metadata_collection("docs").is_some());
}
