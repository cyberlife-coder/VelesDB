//! A database opened on a directory ends the life of every collection in
//! it: a handle kept from the database before writes nothing into the files
//! the new one owns, its drop included.

use super::open_hooks::{run_once_at, At};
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
    assert_eq!(
        kept.get(&[1, 2])
            .expect("test: read")
            .iter()
            .flatten()
            .count(),
        2,
        "reads go on"
    );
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
        let rows = v(&db)
            .get(&(10..20).collect::<Vec<_>>())
            .expect("test: read");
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

#[cfg(unix)]
fn create_v(db: &Database) {
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: create");
}

/// A handle kept on the collection `v` found by the data directory `opened`,
/// whose files are in the one at `first`, writes there, and nothing into the
/// collection made behind the same path once `relink` changed where it leads.
#[cfg(unix)]
fn check_relinked(opened: &std::path::Path, first: &std::path::Path, relink: impl FnOnce()) {
    let edge = |id, of| crate::GraphEdge::new(id, of, of, "REL").expect("test: edge");
    let db = Database::open(opened).expect("test: database");
    let kept = v(&db);
    kept.upsert([with_payload(1)]).expect("test: written");
    drop(db);
    relink();
    let db = Database::open(opened).expect("test: another");
    create_v(&db);
    v(&db).upsert([with_payload(10)]).expect("test: written");
    v(&db).add_edge(edge(10, 10)).expect("test: written");

    kept.upsert([with_payload(2)]).expect("its own files");
    kept.add_edge(edge(2, 1)).expect("its own files");
    kept.flush_full().expect("its own files");

    drop((kept, db));
    for (data, rows, edges) in [
        (opened, &[10][..], [false, true]),
        (first, &[1, 2], [true, false]),
    ] {
        let db = Database::open(data).expect("test: reopen");
        assert_eq!(ids(&v(&db)), rows, "{}", data.display());
        assert_eq!([2, 10].map(|id| v(&db).edge_exists(id)), edges);
    }
}

/// A link on the way to a collection that comes to lead elsewhere takes no
/// write of a handle kept from before with it: that to the data directory, to
/// its parent, or to the collection.
#[cfg(unix)]
#[test]
fn a_handle_writes_in_the_directory_it_was_opened_in() {
    use std::os::unix::fs::symlink;
    for below in ["", "data"] {
        let root = tempfile::tempdir().expect("test: tempdir");
        let [a, b, link] = ["a", "b", "link"].map(|name| root.path().join(name));
        create_v(&Database::open(a.join(below)).expect("test: database"));
        std::fs::create_dir(&b).expect("test: directory");
        symlink(&a, &link).expect("test: link");
        check_relinked(&link.join(below), &a.join(below), || {
            std::fs::remove_file(&link).expect("test: unlinked");
            symlink(&b, &link).expect("test: linked elsewhere");
        });
    }
    let root = tempfile::tempdir().expect("test: tempdir");
    let [a, data] = ["a", "data"].map(|name| root.path().join(name));
    create_v(&Database::open(&a).expect("test: database"));
    std::fs::create_dir(&data).expect("test: directory");
    symlink(a.join("v"), data.join("v")).expect("test: link");
    check_relinked(&data, &a, || {
        std::fs::remove_file(data.join("v")).expect("test: unlinked");
    });
}

/// The path a database was opened by may be relative: the process may move.
#[test]
fn a_data_directory_is_known_by_its_canonical_path() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let data = dir.path().join("data");

    let given = data.join("..").join("data");
    std::fs::create_dir(&data).expect("test: directory");
    let db = Database::open(&given).expect("test: database");

    assert_eq!(db.data_dir(), data.canonicalize().expect("test: there"));
    let Err(Error::DatabaseLocked(named)) = Database::open(&given) else {
        panic!("it is open");
    };
    assert_eq!(named, given.display().to_string(), "as the caller knows it");
}

/// An open that is refused says which file it could not make: a data
/// directory the process may not write in, or not reach, is told by it.
#[test]
fn an_open_that_cannot_make_its_lock_file_names_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let lock = dir.path().join("velesdb.lock");
    std::fs::create_dir(&lock).expect("test: in the way");

    let Err(Error::Io(refused)) = Database::open(dir.path()) else {
        panic!("there is no lock file");
    };

    let why = std::fs::File::create(&lock).expect_err("in the way");
    assert_eq!(refused.kind(), why.kind());
    assert!(refused.to_string().contains("velesdb.lock"), "{refused}");
}

/// The directory of a collection was removed: a handle kept on it does not
/// make it again, half a collection that would hold the name.
#[cfg(unix)]
#[test]
fn a_handle_kept_on_a_removed_directory_leaves_the_name_free() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let data = root.path().join("data");
    let db = Database::open(&data).expect("test: database");
    create_v(&db);
    let kept = v(&db);
    kept.upsert([with_payload(1)]).expect("test: written");
    drop(db);
    std::fs::remove_dir_all(&data).expect("test: removed");
    let db = Database::open(&data).expect("test: another");

    kept.flush_full().expect_err("there is no directory");
    assert!(!data.join("v").exists());
    kept.reorder_for_locality()
        .expect_err("nor for a new order");
    assert!(!data.join("v").exists());
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("the name is free");
}

/// A create that fails ends no life: what is under the name is still the
/// collection of the handle kept on it.
#[cfg(unix)]
#[test]
fn a_create_that_fails_leaves_a_kept_handle_its_collection() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let [data, aside] = ["data", "aside"].map(|name| root.path().join(name));
    let db = Database::open(&data).expect("test: database");
    create_v(&db);
    let kept = v(&db);
    kept.upsert([with_payload(1)]).expect("test: written");
    drop(db);
    let place = data.join("v");
    std::fs::rename(&place, &aside).expect("test: moved");
    let db = Database::open(&data).expect("test: another");
    let _back = run_once_at(At::Built, move || {
        std::fs::rename(&aside, &place).expect("test: moved back");
    });

    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect_err("the name is taken");

    kept.upsert([with_payload(2)]).expect("its own files");
}

/// A directory moved away, and a link to another put in its place: a handle
/// kept on it would write into that one by the paths it knows, and writes
/// nothing once a database is open, on the other or on one still to be made.
#[cfg(unix)]
#[test]
fn a_handle_kept_where_a_link_was_put_writes_nothing() {
    for (moved, made) in [("data", true), ("data/v", true), ("data", false)] {
        let root = tempfile::tempdir().expect("test: tempdir");
        let [data, other, place] = ["data", "other", moved].map(|name| root.path().join(name));
        let db = Database::open(&data).expect("test: database");
        create_v(&db);
        let kept = v(&db);
        kept.upsert([with_payload(1)]).expect("test: written");
        drop(db);
        let db = Database::open(&other).expect("test: another");
        if made {
            create_v(&db);
            v(&db).upsert([with_payload(10)]).expect("test: written");
        }
        drop(db);
        std::fs::rename(&place, root.path().join("aside")).expect("test: moved");
        let to = if moved == "data" {
            other
        } else {
            other.join("v")
        };
        std::os::unix::fs::symlink(to, &place).expect("test: link");

        let db = Database::open(&data).expect("test: database");
        if !made {
            create_v(&db);
            v(&db).upsert([with_payload(10)]).expect("test: written");
        }

        for refused in [kept.upsert([with_payload(2)]), kept.flush_full()] {
            let refused = refused.expect_err("the files are another's");
            assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
        }
        drop((kept, db));
        let db = Database::open(&data).expect("test: reopen");
        assert_eq!(ids(&v(&db)), [10], "{moved}, made before: {made}");
    }
}

/// A data directory moved, and a link to where it is put in its place: what
/// is written by its first path is still written in it, and a database
/// opened elsewhere ends nothing.
#[cfg(unix)]
#[test]
fn a_database_moved_behind_a_link_goes_on() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let [data, big, other] = ["data", "big", "other"].map(|name| root.path().join(name));
    let db = Database::open(&data).expect("test: database");
    create_v(&db);
    std::fs::rename(&data, &big).expect("test: moved");
    std::os::unix::fs::symlink(&big, &data).expect("test: link");

    drop(Database::open(&other).expect("test: another"));

    v(&db).upsert([with_payload(1)]).expect("its own files");
    v(&db).flush_full().expect("its own files");
    drop(db);
    let db = Database::open(&big).expect("test: reopen");
    assert_eq!(ids(&v(&db)), [1]);
}

/// A link is put in the place of a collection's directory before the
/// directory is where it leads, and another database is opened then: the
/// collection is in use, and goes on.
#[cfg(unix)]
#[test]
fn a_collection_in_use_goes_on_while_it_is_moved_behind_a_link() {
    let root = tempfile::tempdir().expect("test: tempdir");
    let [data, aside, big, other] =
        ["data", "aside", "big", "other"].map(|name| root.path().join(name));
    let db = Database::open(&data).expect("test: database");
    create_v(&db);
    std::fs::rename(data.join("v"), &aside).expect("test: moved");
    std::os::unix::fs::symlink(&big, data.join("v")).expect("test: link");

    drop(Database::open(&other).expect("test: another"));
    std::fs::rename(&aside, &big).expect("test: where the link leads");

    v(&db).upsert([with_payload(1)]).expect("its own files");
    v(&db).flush_full().expect("its own files");
    drop(db);
    let db = Database::open(&data).expect("test: reopen");
    assert_eq!(ids(&v(&db)), [1]);
}

/// A collection made by a path that goes through a link stays where it was
/// made, as one opened does.
#[cfg(unix)]
#[test]
fn a_collection_made_through_a_link_stays_where_it_was_made() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().expect("test: tempdir");
    let [a, b, link] = ["a", "b", "link"].map(|name| root.path().join(name));
    for dir in [&a, &b] {
        std::fs::create_dir(dir).expect("test: directory");
    }
    symlink(&a, &link).expect("test: link");
    let (metric, mode) = (DistanceMetric::Euclidean, crate::StorageMode::Full);
    let kept = VectorCollection::create(link.join("v"), "v", 2, metric, mode).expect("made");
    std::fs::remove_file(&link).expect("test: unlinked");
    symlink(&b, &link).expect("test: linked elsewhere");

    kept.upsert([with_payload(1)]).expect("its own files");
    kept.flush_full().expect("its own files");

    drop(kept);
    let there = std::fs::read_dir(&b).expect("test: read").count();
    assert_eq!(there, 0, "another directory");
    let there = VectorCollection::open(a.join("v")).expect("test: reopen");
    assert_eq!(ids(&there), [1]);
}
