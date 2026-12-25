//! A database opened on a directory ends the life of every collection in
//! it: a handle kept from the database before writes nothing into the files
//! the new one owns, its drop included.

use super::Database;
use crate::index::wal_framing::fault;
use crate::storage::{PAYLOAD_LOG, VECTOR_LOG};
use crate::{DistanceMetric, Error, Point, VectorCollection};

fn point(id: u64) -> Point {
    Point::without_payload(id, vec![1.0, 0.0])
}

fn with_payload(id: u64) -> Point {
    Point::new(id, vec![1.0, 0.0], Some(serde_json::json!({ "n": id })))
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

/// A handle whose last write was refused and could not be taken off the log
/// leaves it so once another database has it open: what that one wrote
/// since is behind those bytes.
#[test]
fn a_kept_handle_dropped_cuts_nothing_off_the_logs() {
    for log in [VECTOR_LOG, PAYLOAD_LOG] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open(dir.path()).expect("test: database");
        db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
            .expect("test: create");
        let kept = v(&db);
        kept.upsert([with_payload(1)]).expect("test: written");
        let faults = (fault::fail_rollbacks(log), fault::fail_next_fsync(log));
        kept.upsert([with_payload(2)]).expect_err("test: refused");
        drop(db);
        drop(faults);
        let db = Database::open(dir.path()).expect("test: reopen");
        v(&db).upsert((10..20).map(with_payload)).expect("test: ok");

        drop(kept);

        drop(db);
        let db = Database::open(dir.path()).expect("test: reopen");
        let rows = v(&db).get(&(10..20).collect::<Vec<_>>());
        let whole = rows.iter().flatten().filter(|row| row.payload.is_some());
        assert_eq!(whole.count(), 10, "{log}");
    }
}
