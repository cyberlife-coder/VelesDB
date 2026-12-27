//! A create, a delete, a getter and the load of one collection name, run
//! together: each decides what the name is, and each waits for the other.
//!
//! The tests stop one operation at a point (`open_hooks`) and start the
//! other from there, on another thread. An operation that must wait is
//! seen waiting — not finished after a moment — and is joined once the
//! first is done.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::open_hooks::{counted, reset_counts, run_once_at, At, Counted};
use super::Database;
use crate::config::VelesConfig;
use crate::distance::DistanceMetric;
use crate::error::Error;

fn database() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    (dir, db)
}

fn create(db: &Database, name: &str) -> crate::Result<()> {
    db.create_vector_collection(name, 2, DistanceMetric::Cosine)
}

/// A place to keep the thread a hook started, for the test to join.
type Started<T> = Arc<parking_lot::Mutex<Option<JoinHandle<T>>>>;

/// Starts `run` on another thread and gives it a moment: `true` in the
/// second place when it was still running after it, as an operation that
/// waits for a lock is.
fn start<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> (JoinHandle<T>, bool) {
    let handle = std::thread::spawn(run);
    std::thread::sleep(Duration::from_millis(150));
    let waiting = !handle.is_finished();
    (handle, waiting)
}

/// Arms a hook at `at` that starts `run` on another thread; returns the
/// guard, where the thread is kept, and whether it was seen waiting.
fn start_at<T: Send + 'static>(
    at: At,
    run: impl FnOnce() -> T + Send + 'static,
) -> (
    crate::hook_guard::Armed,
    Started<T>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    let started: Started<T> = Arc::new(parking_lot::Mutex::new(None));
    let waited = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (keep, seen) = (Arc::clone(&started), Arc::clone(&waited));
    let armed = run_once_at(at, move || {
        let (handle, waiting) = start(run);
        seen.store(waiting, std::sync::atomic::Ordering::SeqCst);
        *keep.lock() = Some(handle);
    });
    (armed, started, waited)
}

fn join<T>(started: &Started<T>) -> T {
    let handle = started.lock().take().expect("the hook ran");
    handle.join().expect("test: the other thread")
}

/// Two creates of one name: the second waits for the first, and finds the
/// name taken. Unserialised, both would find the name free and write one
/// directory.
#[test]
fn a_second_create_of_a_name_waits_for_the_first_and_finds_it_taken() {
    let (_dir, db) = database();
    let other = Arc::clone(&db);
    let (_hook, started, waited) = start_at(At::NameFree, move || create(&other, "docs"));

    create(&db, "docs").expect("the first create");

    let second = join(&started);
    assert!(
        waited.load(std::sync::atomic::Ordering::SeqCst),
        "the second create waits while the first holds the name"
    );
    assert!(
        matches!(&second, Err(Error::CollectionExists(_))),
        "{second:?}"
    );
}

/// The cap on the number of collections holds for creates that run
/// together: one that found its name free counts, before it registered.
#[test]
fn creates_that_run_together_do_not_exceed_the_cap() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.limits.max_collections = 1;
    let db = Arc::new(Database::open_with_config(dir.path(), config).expect("test: database"));
    let other = Arc::clone(&db);
    let (_hook, started, _) = start_at(At::NameFree, move || create(&other, "second"));

    create(&db, "first").expect("the first create has the one place");

    let second = join(&started);
    assert!(
        matches!(&second, Err(Error::GuardRail { .. })),
        "the place was taken when the second create counted: {second:?}"
    );
    assert_eq!(db.list_collections(), vec!["first".to_string()]);
    assert!(!dir.path().join("second").exists());
}

/// A create that failed gives its place under the cap back.
#[test]
fn a_create_that_failed_does_not_count_under_the_cap() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.limits.max_collections = 1;
    let db = Database::open_with_config(dir.path(), config).expect("test: database");

    let failed = db.create_vector_collection("first", 0, DistanceMetric::Cosine);

    assert!(failed.is_err(), "test: a dimension of zero is refused");
    create(&db, "first").expect("the place is free");
}

/// A getter of a name being created does not open the directory the
/// create is writing: it waits, and returns the collection the create
/// registered, without reading the directory.
#[test]
fn a_getter_waits_for_the_create_of_its_name_and_returns_its_collection() {
    let (_dir, db) = database();
    let other = Arc::clone(&db);
    let (_hook, started, waited) = start_at(At::Registering, move || {
        reset_counts();
        let got = other.get_vector_collection("docs");
        (got.is_some(), counted(Counted::ConfigReads))
    });

    create(&db, "docs").expect("the create");

    let (found, config_reads) = join(&started);
    assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
    assert!(found, "the getter returns the collection the create made");
    assert_eq!(config_reads, 0, "from the registry: nothing was opened");
}

/// The load of the data directory, called on a database in use, takes
/// each name's lock like a getter: it does not open what a create is
/// writing.
#[test]
fn a_load_waits_for_the_create_of_a_name_and_does_not_open_it_again() {
    let (_dir, db) = database();
    let other = Arc::clone(&db);
    let (_hook, started, waited) = start_at(At::Registering, move || {
        reset_counts();
        other.load_collections().expect("test: load");
        counted(Counted::ConfigReads)
    });

    create(&db, "docs").expect("the create");

    let config_reads = join(&started);
    assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(config_reads, 0, "the name is registered: nothing to open");
    assert_eq!(db.list_collections(), vec!["docs".to_string()]);
}

/// A create of a name being deleted waits until the directory is gone and
/// the name unregistered, and then makes the collection anew.
#[test]
fn a_create_waits_for_the_delete_of_its_name_and_makes_the_collection_anew() {
    let (dir, db) = database();
    create(&db, "docs").expect("test: collection");
    let other = Arc::clone(&db);
    let (_hook, started, waited) = start_at(At::Unregistering, move || create(&other, "docs"));

    db.delete_collection("docs").expect("the delete");

    let created = join(&started);
    assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
    created.expect("the name is free once the delete is done");
    assert!(dir.path().join("docs").join("config.json").exists());
    assert!(db.get_vector_collection("docs").is_some());
}

/// Two getters of a collection found on disk open it once: the second
/// waits for the first, and returns the collection it registered.
#[test]
fn a_second_getter_of_a_name_on_disk_waits_for_the_first_and_opens_nothing() {
    let (dir, db) = database();
    let made_elsewhere = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = Database::open(made_elsewhere.path()).expect("test: database");
    create(&elsewhere, "docs").expect("test: collection");
    drop(elsewhere);
    std::fs::rename(made_elsewhere.path().join("docs"), dir.path().join("docs"))
        .expect("test: put the collection in the data directory");
    let other = Arc::clone(&db);
    let (_hook, started, waited) = start_at(At::Claiming, move || {
        reset_counts();
        let got = other.get_vector_collection("docs");
        (got.is_some(), counted(Counted::ConfigReads))
    });

    let first = db.get_vector_collection("docs");

    let (found, config_reads) = join(&started);
    assert!(first.is_some(), "the first getter opens the collection");
    assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
    assert!(found, "the second returns it");
    assert_eq!(config_reads, 0, "from the registry: opened once");
}
