//! A database opened on a directory ends the life of every collection in
//! it: a handle kept from the database before reads what it holds, and
//! writes nothing into the files the new one owns.

use super::Database;
use crate::{DistanceMetric, Error, Point, VectorCollection};

fn point(id: u64) -> Point {
    Point::without_payload(id, vec![1.0, 0.0])
}

fn v(db: &Database) -> VectorCollection {
    db.get_vector_collection("v").expect("test: v")
}

fn ids(of: &VectorCollection) -> Vec<u64> {
    let mut ids = of.all_ids();
    ids.sort_unstable();
    ids
}

#[test]
fn a_handle_kept_over_a_reopen_writes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let kept = v(&db);
    kept.upsert([point(1)]).expect("test: written");
    drop(db);
    kept.upsert([point(2)])
        .expect("test: no database is open: the handle is the collection's");

    let db = Database::open(dir.path()).expect("test: reopen");

    for refused in [kept.upsert([point(3)]), kept.flush_full()] {
        let refused = refused.expect_err("the files are the new database's");
        assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
    }
    assert_eq!(kept.get(&[1, 2]).iter().flatten().count(), 2, "reads go on");
    v(&db).upsert([point(4)]).expect("test: the new handle");
    drop((kept, db));
    let db = Database::open(dir.path()).expect("test: reopen");
    assert_eq!(ids(&v(&db)), [1, 2, 4]);
}
