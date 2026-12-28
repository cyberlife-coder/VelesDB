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

pub(crate) fn point(id: u64) -> Point {
    Point::without_payload(id, vec![1.0, 0.0])
}

pub(crate) fn made(dir: &Path) -> VectorCollection {
    create(dir).expect("test: collection")
}

fn create(dir: &Path) -> crate::Result<VectorCollection> {
    let (metric, mode) = (DistanceMetric::Euclidean, StorageMode::Full);
    VectorCollection::create(dir.to_path_buf(), "v", 2, metric, mode)
}

pub(crate) fn open(dir: &Path) -> crate::Result<VectorCollection> {
    VectorCollection::open(dir.to_path_buf())
}

pub(crate) fn ids(of: &VectorCollection) -> Vec<u64> {
    let mut ids = of.all_ids();
    ids.sort_unstable();
    ids
}

/// The lock of the collection in `dir`, taken as another process takes it.
pub(crate) fn held_by_another_process(dir: &Path) -> std::fs::File {
    let theirs = std::fs::File::create(dir.join(LOCK)).expect("test: lock file");
    fs2::FileExt::lock_exclusive(&theirs).expect("test: lock");
    theirs
}

fn is_locked(dir: &Path) -> bool {
    let file = std::fs::File::create(dir.join(LOCK)).expect("test: lock file");
    fs2::FileExt::try_lock_exclusive(&file).is_err()
}

/// What is in each file of `dir` but the lock, which Windows does not read.
pub(crate) fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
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
pub(crate) fn wait_until(what: &str, done: impl Fn() -> bool) {
    let asked = Instant::now();
    while !done() {
        assert!(asked.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[track_caller]
pub(crate) fn assert_in_use<T>(outcome: crate::Result<T>) {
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

    let (life, taking_over) = in_claimed_dir(&v, Found::Collection, None, |claim| {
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
        forget_dir_after(&v, None, || {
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
// Windows removes no file that is open.
#[cfg(unix)]
#[test]
fn a_directory_emptied_by_hand_is_free() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let kept = made(&v);
    for entry in std::fs::read_dir(&v).expect("test: directory") {
        std::fs::remove_file(entry.expect("test: entry").path()).expect("test: emptied");
    }

    let again = made(&v);

    assert!(kept.upsert([point(1)]).is_err(), "its files are gone");
    again
        .upsert([point(2)])
        .expect("the collection made after it");
    assert_eq!(ids(&again), [2]);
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
    drop(open(&v).expect("free"));
    let theirs = held_by_another_process(&v);
    let asked = Instant::now();
    assert_in_use(open(&v));
    assert!(asked.elapsed() >= STARTING, "held again, waited for again");
    drop(theirs);
}

/// Moved while it is loaded, a directory leaves its path to another one: the
/// stores opened after that are in the other, and what was loaded is of neither.
#[cfg(unix)]
#[test]
fn a_collection_moved_while_it_is_loaded_is_not_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    let restored = dir.path().join("restored");
    let one = made(&v);
    one.upsert([point(1)]).expect("test: write");
    drop(one);
    drop(made(&restored));
    let life = life_for(&v);

    let (loaded, second) = std::thread::scope(|scope| {
        let mut second = None;
        let loaded = in_claimed_dir(&v, Found::Collection, None, |claim| {
            std::fs::rename(&v, dir.path().join("old")).expect("test: moved");
            std::fs::rename(&restored, &v).expect("test: restored");
            second = Some(scope.spawn(|| open(&v)));
            wait_until("the second open waits", || life.is_ending());
            Ok(claim)
        });
        (loaded, second.expect("test: started").join())
    });

    assert_in_use(loaded);
    let second = second.expect("test: opened").expect("alone in it");
    second.upsert([point(2)]).expect("its own directory");
    assert_eq!(ids(&second), [2]);
    drop(second);
    let old = open(&dir.path().join("old")).expect("whole");
    assert_eq!(ids(&old), [1]);
}

#[cfg(unix)]
#[test]
fn a_collection_moved_while_it_is_loaded_is_refused_though_nobody_took_its_place() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));

    let loaded = in_claimed_dir(&v, Found::Collection, None, |claim| {
        std::fs::rename(&v, dir.path().join("old")).expect("test: moved");
        std::fs::create_dir(&v).expect("test: another");
        Ok(claim)
    });

    assert_in_use(loaded);
}

/// The lock of a directory that was here goes once no store is closed in it.
#[cfg(unix)]
#[test]
fn a_directory_replaced_stays_locked_until_its_stores_are_closed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (v, old) = (dir.path().join("v"), dir.path().join("old"));
    let kept = made(&v);
    let life = life_for(&v);
    std::fs::rename(&v, &old).expect("test: moved");
    let entered = std::sync::Barrier::new(2);

    std::thread::scope(|scope| {
        scope.spawn(|| {
            let store = life.enter_to_close().expect("not ended yet");
            entered.wait();
            wait_until("the next one is claimed", || life.is_ending());
            let seen = Instant::now();
            while seen.elapsed() < Duration::from_millis(50) {
                assert!(is_locked(&old), "a store is still closing");
            }
            drop(store);
        });
        entered.wait();
        drop(made(&v));
    });

    assert!(!is_locked(&old));
    drop(kept);
}
