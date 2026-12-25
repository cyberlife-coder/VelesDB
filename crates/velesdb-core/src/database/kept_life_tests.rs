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

/// What became of the data directory a handle was kept from.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq)]
enum Was {
    Removed,
    /// Moved, and opened and closed where it is before another is made.
    OpenedElsewhere,
    /// Moved, and opened where it is beside the one made in its place.
    OpenedBeside,
}

/// A database made where another was: its collection takes every write, and
/// the handle kept from the other none, whatever became of the directory of
/// that one.
#[cfg(unix)]
#[test]
fn a_collection_made_in_the_place_of_another_is_its_own() {
    for was in [Was::Removed, Was::OpenedElsewhere, Was::OpenedBeside] {
        let root = tempfile::tempdir().expect("test: tempdir");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(root.path(), &link).expect("test: link");
        // By a link: the path of a directory to come is not its canonical one.
        let [data, old] = ["data", "old"].map(|name| link.join(name));
        let text = |id| Point::new(id, vec![1.0, 0.0], Some(serde_json::json!({"t": "blue"})));
        let create = |db: &Database| {
            db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
                .expect("test: create");
        };
        let db = Database::open(&data).expect("test: database");
        create(&db);
        let kept = v(&db);
        kept.upsert([text(1)]).expect("test: written");
        drop(db);
        if was == Was::Removed {
            std::fs::remove_dir_all(&data).expect("test: removed");
        } else {
            std::fs::rename(&data, &old).expect("test: moved");
        }
        if was == Was::OpenedElsewhere {
            drop(Database::open(&old).expect("test: opened elsewhere"));
        }
        let db = Database::open(&data).expect("test: another");
        create(&db);
        v(&db)
            .upsert([text(10)])
            .expect("the collection is its own");

        let beside = (was == Was::OpenedBeside).then(|| Database::open(&old).expect("test: old"));

        let refused = kept.upsert([text(2)]).expect_err("the files are another's");
        assert!(
            matches!(refused, Error::CollectionDropped(_)),
            "{was:?}: {refused}"
        );
        kept.flush_full().expect_err("so is what a flush writes");
        let written = v(&db).upsert([text(11)]);
        written.unwrap_or_else(|error| panic!("{was:?}: {error}"));
        drop((kept, beside, db));
        let db = Database::open(&data).expect("test: reopen");
        assert_eq!(ids(&v(&db)), [10, 11], "{was:?}");
        let found = v(&db).text_search("blue", 9).expect("test: searched");
        assert_eq!(found.len(), 2, "{was:?}");
    }
}
