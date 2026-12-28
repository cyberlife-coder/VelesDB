//! A collection of the data directory that another process has open, or another
//! database: it is left to it, said to be in use wherever it is asked for, and
//! opened once it is free.

use std::time::Instant;

use super::open_hooks::{run_once_at, At};
use crate::collection::one_open_tests::{
    assert_in_use, files, held_by_another_process, ids, made, point,
};
use crate::database::{Database, GatedRead};
use crate::storage::dir_lock::STARTING;
use crate::{DistanceMetric, Error, GraphCollection, GraphSchema};

fn database(dir: &std::path::Path) -> Database {
    Database::open(dir).expect("test: database")
}

#[track_caller]
fn assert_named_v(error: &Error) {
    assert!(
        matches!(error, Error::CollectionInUse(name) if name == "v"),
        "by its name, and no path: {error}"
    );
}

/// Deleted, the collection would go on being written under another name, and
/// by its path in the next one made.
#[test]
fn a_collection_another_process_has_is_neither_deleted_nor_made_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let made = made(&v);
    made.upsert([point(1)]).expect("test: write");
    drop(made);
    let theirs = held_by_another_process(&v);
    let db = Database::open(dir.path()).expect("opened without it");
    let before = files(&v);

    let refused = || {
        let created = db.create_vector_collection("v", 2, DistanceMetric::Cosine);
        [
            created.expect_err("not made again"),
            db.delete_collection("v").expect_err("not deleted"),
            db.missing_collection("v"),
        ]
    };
    refused().iter().for_each(assert_named_v);
    // Damaged since, it is not opened, and is theirs all the same.
    std::fs::write(v.join("config.json"), b"{").expect("test: damage");
    refused().iter().for_each(assert_named_v);

    std::fs::write(
        v.join("config.json"),
        &before[&v.join("config.json").display().to_string()],
    )
    .expect("test: repair");
    assert_eq!(files(&v), before);
    drop(theirs);
    let own = db.get_vector_collection("v").expect("free, and opened");
    assert_eq!(ids(&own), [1]);
    drop(own);
    db.delete_collection("v").expect("free, and deleted");
    assert!(!v.exists());
}

/// A read and a write of it say why, and a drop `IF EXISTS` does not pass over
/// it; a name that is not there is not found.
#[test]
fn a_statement_on_a_collection_another_process_has_says_so() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let theirs = held_by_another_process(&v);
    let db = Database::open(dir.path()).expect("opened without it");
    let none = std::collections::HashMap::new();
    let run = |statement: &str| {
        let parsed = crate::velesql::Parser::parse(statement).expect(statement);
        db.execute_query(&parsed, &none).map(|_| ())
    };

    let codes: Vec<_> = [
        "SELECT * FROM v LIMIT 1",
        "SELECT * FROM nowhere LIMIT 1",
        "UPDATE v SET a = 1 WHERE id = 1",
        "DELETE FROM v WHERE id = 1",
        "DESCRIBE COLLECTION v",
        "FLUSH v",
        "DROP COLLECTION IF EXISTS v",
        "DROP COLLECTION IF EXISTS nowhere",
    ]
    .map(|statement| (statement, run(statement).map_err(|e| e.code()).err()))
    .into();

    assert_eq!(
        codes,
        [
            ("SELECT * FROM v LIMIT 1", Some("VELES-041")),
            ("SELECT * FROM nowhere LIMIT 1", Some("VELES-002")),
            ("UPDATE v SET a = 1 WHERE id = 1", Some("VELES-041")),
            ("DELETE FROM v WHERE id = 1", Some("VELES-041")),
            ("DESCRIBE COLLECTION v", Some("VELES-041")),
            ("FLUSH v", Some("VELES-041")),
            ("DROP COLLECTION IF EXISTS v", Some("VELES-041")),
            ("DROP COLLECTION IF EXISTS nowhere", None),
        ]
    );
    assert_named_v(&db.collection_diagnostics("v").expect_err("not open"));
    let (query, filter) = ("x", None);
    let read = GatedRead::Text {
        query,
        k: 1,
        filter,
    };
    let searched = db.gated_search("v", None, None, read);
    assert_named_v(&searched.expect_err("not open"));
    assert_eq!(db.collections_in_use().expect("test: list"), ["v"]);
    drop(theirs);
    assert!(db.collections_in_use().expect("test: list").is_empty());
}

/// An open one is not looked at on disk: opened again, it would be taken from
/// the handles that have it.
#[test]
fn a_look_for_those_in_use_leaves_the_open_ones_alone() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(made(&dir.path().join("v")));
    let db = database(dir.path());
    let own = db.get_vector_collection("v").expect("test: v");

    assert!(db.collections_in_use().expect("test: list").is_empty());

    own.upsert([point(1)]).expect("the handle goes on");
}

/// One found in use may be free since, and of another kind than the one asked
/// for: it is looked at again, or the caller would try again for ever.
#[test]
fn a_collection_free_again_is_not_said_to_be_in_use() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let g = dir.path().join("g");
    let made = GraphCollection::create(
        g.clone(),
        "g",
        None,
        DistanceMetric::Cosine,
        GraphSchema::schemaless(),
    );
    drop(made.expect("test: graph"));
    let theirs = held_by_another_process(&g);
    let db = database(dir.path());
    assert!(db.get_vector_collection("g").is_none());
    assert_in_use(Err::<(), _>(db.missing_collection("g")));
    drop(theirs);

    // It was in use when the getter looked: said once more, and opened.
    assert!(db.get_vector_collection("g").is_none());
    assert_in_use(Err::<(), _>(db.missing_collection("g")));

    assert!(db.get_vector_collection("g").is_none());
    let missing = db.missing_collection("g");
    assert_eq!(missing.code(), "VELES-002", "{missing}");
}

/// The locks a process being started keeps go together: one wait is enough.
#[test]
fn a_database_waits_once_for_all_the_collections_others_have() {
    const HELD: u32 = 12;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let theirs: Vec<_> = (0..HELD)
        .map(|i| {
            let v = dir.path().join(format!("v{i}"));
            drop(made(&v));
            held_by_another_process(&v)
        })
        .collect();

    let asked = Instant::now();
    let db = database(dir.path());
    let waited = asked.elapsed();

    assert!(db.list_collections().is_empty());
    assert!(waited >= STARTING, "{waited:?}");
    assert!(waited < HELD / 2 * STARTING, "{waited:?}");
    drop(theirs);
}

/// Another process may take the collection between the rename that publishes it
/// and its open: it is theirs until they drop it, not a damaged one.
#[test]
fn a_collection_taken_as_it_is_made_is_in_use() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let v = dir.path().join("v");
    let (keep, theirs) = std::sync::mpsc::channel();
    let taken = v.clone();
    let armed = run_once_at(At::Published, move || {
        keep.send(held_by_another_process(&taken))
            .expect("test: held");
    });

    let made = db.create_vector_collection("v", 2, DistanceMetric::Cosine);

    drop(armed);
    assert_named_v(&made.expect_err("they have it"));
    assert_named_v(&db.missing_collection("v"));
    drop(theirs);
    assert!(db.get_vector_collection("v").is_some(), "whole, and free");
}

#[cfg(unix)]
mod linked {
    //! A link in a data directory leads to a collection of another open
    //! database: it stays that one's, as if the other were another process.

    use super::*;
    use crate::index::dir_life::Found;
    use crate::index::wal_appender::in_claimed_dir;
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::TempDir;

    /// Two data directories: `v` in the first, and a link to it in the second.
    fn linked() -> (TempDir, TempDir) {
        let dirs = [(); 2].map(|()| tempfile::tempdir().expect("test: tempdir"));
        let [one, two] = dirs;
        drop(made(&one.path().join("v")));
        std::os::unix::fs::symlink(one.path().join("v"), two.path().join("v")).expect("test: link");
        (one, two)
    }

    #[test]
    fn a_database_does_not_take_a_collection_of_another_one() {
        for reopened in [false, true] {
            let (one, two) = linked();
            let db = database(one.path());
            if !reopened {
                db.delete_collection("v").expect("test: deleted");
                db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
                    .expect("test: collection");
            }
            let own = db.get_vector_collection("v").expect("test: v");

            let other = database(two.path());

            assert!(other.get_vector_collection("v").is_none());
            assert_named_v(&other.missing_collection("v"));
            assert_in_use(other.delete_collection("v"));
            own.upsert([point(1)]).expect("the first goes on");
            drop((own, db));
            let theirs = other.get_vector_collection("v").expect("free, and opened");
            assert_eq!(ids(&theirs), [1]);
        }
    }

    /// It is the first one's from before it is loaded: a database that waited
    /// for the end of the load, and took it then, would leave it to nobody.
    #[test]
    fn a_collection_another_database_is_loading_is_left_to_it() {
        let (one, two) = linked();
        let first = Arc::new(());
        let v = one.path().join("v");

        let theirs = in_claimed_dir(&v, Found::Collection, Some(&first), |claim| {
            let (tell, told) = std::sync::mpsc::channel();
            let two = two.path().to_path_buf();
            std::thread::spawn(move || {
                let other = database(&two);
                let _ = tell.send(other.missing_collection("v"));
            });
            let missing = told
                .recv_timeout(Duration::from_secs(60))
                .expect("it opens without waiting for the load");
            assert_named_v(&missing);
            Ok(claim)
        });

        drop(theirs.expect("the first has it"));
    }

    /// Its `config.json` damaged under it, the collection is still open there.
    #[test]
    fn a_damaged_collection_of_another_database_is_left_to_it() {
        let (one, two) = linked();
        let db = database(one.path());
        let own = db.get_vector_collection("v").expect("test: v");
        std::fs::write(one.path().join("v/config.json"), b"{").expect("test: damage");

        let other = database(two.path());

        assert_named_v(&other.delete_collection("v").expect_err("theirs"));
        own.upsert([point(1)]).expect("the first goes on");
    }

    /// A database that could not open the collection has not got it.
    #[test]
    fn a_collection_its_database_could_not_open_is_free() {
        let (one, two) = linked();
        let config = one.path().join("v/config.json");
        let whole = std::fs::read(&config).expect("test: config");
        std::fs::write(&config, b"{").expect("test: damage");
        let kept = crate::index::dir_life::life_for(&one.path().join("v"));
        let db = database(one.path());
        assert!(db.get_vector_collection("v").is_none());
        std::fs::write(&config, whole).expect("test: repair");

        let other = database(two.path());

        assert!(other.get_vector_collection("v").is_some());
        assert!(!kept.is_alive());
        assert_named_v({
            assert!(db.get_vector_collection("v").is_none());
            &db.missing_collection("v")
        });
    }
}
