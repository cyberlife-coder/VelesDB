//! A collection directory is open once: the files of a collection are
//! written from offsets and maps one handle keeps, so a second one opened
//! beside it — by the path, whatever leads there, by a database, by another
//! process — is refused until the first is dropped.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::database::Database;
use crate::index::dir_life::{life_for, Found};
use crate::index::wal_appender::{forget_dir, forget_dir_after, in_claimed_dir};
use crate::storage::dir_lock::STARTING;
use crate::{
    DistanceMetric, Error, GraphCollection, MetadataCollection, Point, StorageMode,
    VectorCollection,
};

const LOCK: &str = "collection.lock";

fn point(id: u64) -> Point {
    Point::without_payload(id, vec![1.0, 0.0])
}

fn made(dir: &Path) -> VectorCollection {
    create(dir).expect("test: collection")
}

fn create(dir: &Path) -> crate::Result<VectorCollection> {
    let (metric, mode) = (DistanceMetric::Euclidean, StorageMode::Full);
    VectorCollection::create(dir.to_path_buf(), "v", 2, metric, mode)
}

fn open(dir: &Path) -> crate::Result<VectorCollection> {
    VectorCollection::open(dir.to_path_buf())
}

fn ids(of: &VectorCollection) -> Vec<u64> {
    let mut ids = of.all_ids();
    ids.sort_unstable();
    ids
}

/// The lock of the collection in `dir`, taken as another process takes it.
fn held_by_another_process(dir: &Path) -> std::fs::File {
    let theirs = std::fs::File::create(dir.join(LOCK)).expect("test: lock file");
    fs2::FileExt::lock_exclusive(&theirs).expect("test: lock");
    theirs
}

fn is_locked(dir: &Path) -> bool {
    let file = std::fs::File::create(dir.join(LOCK)).expect("test: lock file");
    fs2::FileExt::try_lock_exclusive(&file).is_err()
}

/// What is in each file of `dir` but the lock, which Windows does not read.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let entries = std::fs::read_dir(dir).expect("test: directory");
    let paths = entries.map(|entry| entry.expect("test: entry").path());
    paths
        .filter(|path| path.is_file() && !path.ends_with(LOCK))
        .map(|path| {
            let bytes = std::fs::read(&path).expect("test: read");
            (path.display().to_string(), bytes)
        })
        .collect()
}

#[track_caller]
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let asked = Instant::now();
    while !done() {
        assert!(asked.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[track_caller]
fn assert_in_use<T>(outcome: crate::Result<T>) {
    let Err(error) = outcome else {
        panic!("a second handle on the directory");
    };
    assert_eq!(error.code(), "VELES-041", "{error}");
}

#[test]
fn a_second_open_is_refused_until_the_first_is_dropped() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let first = made(&v);
    first.upsert([point(1)]).expect("test: write");
    let clone = first.clone();

    assert_in_use(open(&v));
    assert_in_use(GraphCollection::open(v.clone()));
    assert_in_use(MetadataCollection::open(v.clone()));
    first.upsert([point(2)]).expect("the first goes on");
    drop(first);
    assert_in_use(open(&v));
    clone.upsert([point(3)]).expect("so does its clone");
    drop(clone);

    assert_eq!(ids(&open(&v).expect("nobody has it")), [1, 2, 3]);
}

/// A create in the directory of a collection in use would write its files
/// anew under the handle.
#[test]
fn a_create_over_a_collection_in_use_is_refused() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let first = made(&v);
    first.upsert([point(1)]).expect("test: write");

    assert_in_use(create(&v));

    first.upsert([point(2)]).expect("the first goes on");
    drop(first);
    assert_eq!(ids(&open(&v).expect("test: reopen")), [1, 2]);
}

#[test]
fn a_collection_of_an_open_database_is_not_opened_by_its_path() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    let v = dir.path().join("v");

    assert_in_use(open(&v));

    let own = db.get_vector_collection("v").expect("test: v");
    own.upsert([point(1)]).expect("the database goes on");
    drop((own, db));
    assert_eq!(ids(&open(&v).expect("the database is closed")), [1]);
}

/// The next database takes the directory over from a handle kept; an open by
/// the path does not.
#[test]
fn a_kept_handle_yields_to_a_database_only() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let kept = made(&v);
    assert_in_use(open(&v));

    let db = Database::open(dir.path()).expect("test: database");

    let refused = kept.upsert([point(1)]);
    assert!(
        matches!(refused, Err(Error::CollectionDropped(_))),
        "{refused:?}"
    );
    let own = db.get_vector_collection("v").expect("opened");
    own.upsert([point(2)]).expect("its own");
    // The one kept has nothing to give back any more.
    drop(kept);
    assert_in_use(open(&v));
}

#[cfg(unix)]
#[test]
fn a_directory_in_use_is_known_whatever_leads_to_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (v, moved, link) = (
        dir.path().join("v"),
        dir.path().join("moved"),
        dir.path().join("link"),
    );
    let first = made(&v);
    std::os::unix::fs::symlink(&v, &link).expect("test: link");
    assert_in_use(open(&link));

    std::fs::rename(&v, &moved).expect("test: rename");
    assert_in_use(open(&moved));

    drop(first);
    open(&moved).expect("nobody has it");
}

/// A directory put in the place of one in use is another: it is opened, and
/// the handle kept on the first writes nothing into it.
#[cfg(unix)]
#[test]
fn a_directory_put_in_the_place_of_one_in_use_is_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (v, other) = (dir.path().join("v"), dir.path().join("other"));
    let first = made(&v);
    first.upsert([point(1)]).expect("test: write");
    drop(made(&other));
    std::fs::rename(&v, dir.path().join("aside")).expect("test: moved aside");
    std::fs::rename(&other, &v).expect("test: put in its place");

    let second = open(&v).expect("another directory");

    let refused = first.upsert([point(2)]);
    assert!(
        matches!(refused, Err(Error::CollectionDropped(_))),
        "{refused:?}"
    );
    assert!(ids(&second).is_empty());
}

#[test]
fn an_open_that_failed_leaves_the_directory_free() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let config = std::fs::read(v.join("config.json")).expect("test: read");
    std::fs::write(v.join("config.json"), b"{").expect("test: damage");
    assert!(open(&v).is_err(), "test: damaged");

    std::fs::write(v.join("config.json"), config).expect("test: repair");

    open(&v).expect("nobody has it");
}

#[test]
fn of_many_opens_at_once_one_has_the_directory() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let start = std::sync::Barrier::new(8);

    let opened: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    open(&v)
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("test: thread"))
            .collect()
    });

    let (one, refused): (Vec<_>, Vec<_>) = opened.into_iter().partition(Result::is_ok);
    assert_eq!((one.len(), refused.len()), (1, 7));
    refused.into_iter().for_each(assert_in_use);
}

/// Another process has a descriptor of its own on the lock file, as this
/// test has.
#[test]
fn a_directory_another_process_has_is_refused() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let theirs = held_by_another_process(&v);

    assert_in_use(open(&v));
    let db = Database::open(dir.path()).expect("the database opens without it");
    assert!(db.get_vector_collection("v").is_none(), "not opened");
    drop(theirs);

    assert!(db.get_vector_collection("v").is_some(), "free, and opened");
}

/// The lock comes before anything is read or written in the directory: a
/// replacement the other process is writing is not a leftover, and what is in
/// the files is not looked at.
#[test]
fn a_directory_another_process_has_is_left_as_it_is() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    std::fs::write(v.join("config.json.tmp.a1B2c3"), b"half").expect("test: a replacement");
    std::fs::write(v.join("config.json"), b"{").expect("test: damage");
    let theirs = held_by_another_process(&v);
    let before = files(&v);

    assert_in_use(open(&v));
    assert_in_use(create(&v));

    assert_eq!(files(&v), before);
    drop(theirs);
}

/// Two processes that make one collection at once: the second writes nothing
/// in the directory the first is filling.
#[test]
fn a_directory_another_process_is_filling_is_left_to_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let theirs = held_by_another_process(dir.path());

    assert_in_use(create(dir.path()));

    assert_eq!(files(dir.path()), BTreeMap::new());
    drop(theirs);
}

#[test]
fn an_open_where_there_is_no_collection_leaves_nothing_there() {
    let dir = tempfile::tempdir().expect("test: tempdir");

    let Err(error) = open(dir.path()) else {
        panic!("no collection there");
    };

    assert!(matches!(error, Error::Io(_)), "{error:?}");
    let left = std::fs::read_dir(dir.path()).expect("test: directory");
    assert_eq!(left.count(), 0);
}

/// What still holds the directory's life when a collection is made there is of
/// the one before.
#[test]
fn a_create_ends_the_life_of_what_was_there() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let before = life_for(&v);

    let again = made(&v);

    assert!(!before.is_alive());
    again.upsert([point(1)]).expect("its own life");
}

/// The stores of a collection being loaded take the life of the directory one
/// after the other: a database ends it before the first or after the last.
#[test]
fn a_directory_is_taken_over_once_its_collection_is_loaded() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));

    let (life, taking_over) = in_claimed_dir(&v, Found::Collection, |claim| {
        let life = life_for(&v);
        let path = v.clone();
        let taking_over = std::thread::spawn(move || forget_dir(&path));
        wait_until("the database waits", || life.is_ending());
        assert!(life.is_alive(), "its stores are opened in one life");
        drop(claim);
        Ok((life, taking_over))
    })
    .expect("test: loaded");

    taking_over.join().expect("test: taken over");
    assert!(!life.is_alive());
}

/// Another process gets the directory once no store writes in it any more.
#[test]
fn a_directory_taken_over_stays_locked_until_its_stores_are_closed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let kept = made(&v);
    let life = life_for(&v);
    let (closing, go) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));

    std::thread::scope(|scope| {
        scope.spawn(|| {
            closing.wait();
            let store = life.enter_to_close().expect("not ended yet");
            go.wait();
            wait_until("the life is forgotten", || {
                !std::sync::Arc::ptr_eq(&life_for(&v), &life)
            });
            let seen = Instant::now();
            while seen.elapsed() < Duration::from_millis(50) {
                assert!(is_locked(&v), "a store is still closing");
            }
            drop(store);
        });
        forget_dir_after(&v, || {
            closing.wait();
            go.wait();
            Ok(())
        })
        .expect("test: taken over");
    });

    assert!(!is_locked(&v));
    drop(kept);
}

/// The directory is given back after everything the collection holds is
/// closed, its caller's code included.
#[test]
fn a_dropped_collection_stays_locked_until_it_is_closed() {
    use crate::collection::auto_reindex::{AutoReindexConfig, AutoReindexManager};
    struct Looks(std::path::PathBuf, std::sync::mpsc::Sender<bool>);
    impl Drop for Looks {
        fn drop(&mut self) {
            self.1.send(is_locked(&self.0)).expect("test: told");
        }
    }
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let collection = made(&v);
    let (tell, told) = std::sync::mpsc::channel();
    let looks = Looks(v.clone(), tell);
    let manager = AutoReindexManager::new(AutoReindexConfig::default());
    manager.on_event(move |_| {
        let _ = &looks;
    });
    collection.attach_auto_reindex(std::sync::Arc::new(manager));

    drop(collection);

    assert!(told.recv().expect("test: closed"), "locked while it closes");
    assert!(!is_locked(&v), "and free after");
}

/// Emptied, the directory keeps its identity, as a new one often gets that of
/// the one removed: the lock file is what tells that the collection is gone.
#[test]
fn a_directory_emptied_by_hand_is_free() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let kept = made(&v);
    for entry in std::fs::read_dir(&v).expect("test: directory") {
        // Windows keeps the files that are open.
        if std::fs::remove_file(entry.expect("test: entry").path()).is_err() {
            return;
        }
    }

    let again = made(&v);

    assert!(kept.upsert([point(1)]).is_err(), "its files are gone");
    again
        .upsert([point(2)])
        .expect("the collection made after it");
    assert_eq!(ids(&again), [2]);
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

    assert_in_use(db.delete_collection("v"));
    assert_in_use(db.create_vector_collection("v", 2, DistanceMetric::Cosine));
    // Damaged since, it is not opened, and is theirs all the same.
    std::fs::write(v.join("config.json"), b"{").expect("test: damage");
    assert_in_use(db.delete_collection("v"));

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
    drop(theirs);
}

/// A lock about to be closed is waited for by the first who ask, and not by
/// each of those that come after.
#[test]
fn a_collection_another_process_has_is_waited_for_once() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let theirs = held_by_another_process(&v);
    let asked = Instant::now();
    assert_in_use(open(&v));
    assert!(asked.elapsed() >= STARTING);

    let asked = Instant::now();
    (0..40).for_each(|_| assert_in_use(open(&v)));
    assert!(asked.elapsed() < 20 * STARTING, "{:?}", asked.elapsed());

    drop(theirs);
    open(&v).expect("free");
}

/// A link in a data directory leads to a collection of another open database:
/// it stays that one's, as it would if the other were another process.
#[cfg(unix)]
#[test]
fn a_database_does_not_take_a_collection_of_another_one() {
    let (one, two) = (
        tempfile::tempdir().expect("test: tempdir"),
        tempfile::tempdir().expect("test: tempdir"),
    );
    let db = Database::open(one.path()).expect("test: database");
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    let own = db.get_vector_collection("v").expect("test: v");
    std::os::unix::fs::symlink(one.path().join("v"), two.path().join("v")).expect("test: link");

    let other = Database::open(two.path()).expect("opened without it");

    assert!(other.get_vector_collection("v").is_none());
    assert_in_use(Err::<(), _>(other.missing_collection("v")));
    assert_in_use(other.delete_collection("v"));
    own.upsert([point(1)]).expect("the first goes on");
    drop((own, db));
    let theirs = other.get_vector_collection("v").expect("free, and opened");
    assert_eq!(ids(&theirs), [1]);
}
