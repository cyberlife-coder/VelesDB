//! A collection directory is open once: the files of a collection are
//! written from offsets and maps one handle keeps, so a second one opened
//! beside it — by the path, whatever leads there, by a database, by another
//! process — is refused until the first is dropped.

use std::path::Path;

use crate::database::Database;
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
    let theirs = std::fs::File::create(v.join(LOCK)).expect("test: lock file");
    fs2::FileExt::lock_exclusive(&theirs).expect("test: lock");

    assert_in_use(open(&v));
    let db = Database::open(dir.path()).expect("the database opens without it");
    assert!(db.get_vector_collection("v").is_none(), "not opened");
    drop(theirs);

    assert!(db.get_vector_collection("v").is_some(), "free, and opened");
}
