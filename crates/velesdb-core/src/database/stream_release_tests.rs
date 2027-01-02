//! A collection and its stream do not keep each other: a delete takes the
//! collection from the stream, and the last handle dropped writes what waits
//! and ends it.

use std::path::Path;
use std::time::Duration;

use super::Database;
use crate::collection::streaming::{BackpressureError, StreamingConfig};
use crate::test_fixtures::fixtures::capture_warns;
use crate::{DistanceMetric, Point, VectorCollection};

/// A runtime of one thread, the test's: the task runs only while the test
/// waits.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test: runtime")
}

fn point(id: u64) -> Point {
    Point::without_payload(id, vec![1.0, 0.0])
}

/// The collection `v` with a stream, one point written and `queued` more
/// in the stream, which flushes on no timer the test waits for.
fn streaming(db: &Database, queued: u64) -> VectorCollection {
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let v = db.get_vector_collection("v").expect("test: v");
    v.upsert([point(100)]).expect("test: written");
    v.enable_streaming(StreamingConfig::new(16, 1000, 3_600_000))
        .expect("test: stream");
    for id in 0..queued {
        v.stream_insert(point(id)).expect("test: queued");
    }
    v
}

/// Whether this process has a file in `data` open or mapped, the lock file
/// aside. Always `false` where it cannot be told.
fn holds_files(data: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return super::whole_delete_tests::in_use(data)
        .iter()
        .any(|file| !file.ends_with("velesdb.lock"));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = data;
        false
    }
}

/// The delete closes the files at once — the runtime ran nothing since —
/// and the points still queued are reported refused, as any the stream's
/// write refuses.
#[test]
fn a_delete_takes_the_collection_from_its_stream() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let ((), logged) = capture_warns(|| {
        runtime().block_on(async {
            drop(streaming(&db, 3));
            assert_eq!(db.flush_all(), 0);

            db.delete_collection("v").expect("the delete");

            assert!(!holds_files(dir.path()), "closed by the delete");
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
    });
    let refused: Vec<_> = logged
        .iter()
        .filter(|line| line.contains("Streaming drain flush failed"))
        .collect();
    assert_eq!(refused.len(), 1, "{logged:?}");
    for part in ["VELES-040", "points=3"] {
        assert!(refused[0].contains(part), "{part}: {}", refused[0]);
    }
}

/// A producer that kept its handle is told: the collection is gone. Its
/// handle keeps the files, the stream does not.
#[test]
fn a_producer_with_a_kept_handle_is_told_of_the_delete() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    runtime().block_on(async {
        let kept = streaming(&db, 0);

        db.delete_collection("v").expect("the delete");

        for refused in [
            kept.stream_insert(point(1)).map(|()| 1),
            kept.stream_insert_batch(vec![point(1)]),
        ] {
            let refused = refused.expect_err("the collection is gone");
            assert!(
                matches!(refused, BackpressureError::CollectionDropped),
                "{refused}"
            );
        }
        drop(kept);
        assert!(!holds_files(dir.path()), "no handle is left");
    });
}

/// How a stream is ended with points in it: the runtime it ran on, and the
/// thread that drops the last handle.
type End = fn(&Path, u64);

fn on_a_runtime_of_one_thread(data: &Path, queued: u64) {
    runtime().block_on(async {
        let db = Database::open(data).expect("test: database");
        drop(streaming(&db, queued));
        drop(db);
        assert_all_there(data, queued);
    });
}

fn on_a_worker(data: &Path, queued: u64) {
    let runtime = tokio::runtime::Runtime::new().expect("test: runtime");
    let path = data.to_path_buf();
    let task = runtime.spawn(async move {
        let db = Database::open(&path).expect("test: database");
        drop(streaming(&db, queued));
        drop(db);
        assert_all_there(&path, queued);
    });
    runtime.block_on(task).expect("test: the task");
}

fn with_the_blocking_pool_full(data: &Path, queued: u64) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("test: runtime");
    let (release, held) = std::sync::mpsc::channel::<()>();
    let _full = runtime.spawn_blocking(move || held.recv());
    let _in = runtime.enter();
    let db = Database::open(data).expect("test: database");
    let v = db_with_batches_of(&db, 2);
    for id in 0..queued {
        v.stream_insert(point(id)).expect("test: queued");
    }
    // The task hands a batch to the pool, which does not run it.
    std::thread::sleep(Duration::from_millis(100));
    drop((v, db));
    assert_all_there(data, queued);
    drop(release);
}

fn once_the_runtime_is_gone(data: &Path, queued: u64) {
    let gone = runtime();
    let v = {
        let _in = gone.enter();
        let db = Database::open(data).expect("test: database");
        streaming(&db, queued)
    };
    gone.shutdown_background();
    let refused = v.stream_insert(point(50)).expect_err("nothing drains");
    assert!(matches!(refused, BackpressureError::DrainTaskDead));
    drop(v);
    assert_all_there(data, queued);
}

fn during_a_panic(data: &Path, queued: u64) {
    let runtime = runtime();
    let _in = runtime.enter();
    let panicked = std::panic::catch_unwind(|| {
        let db = Database::open(data).expect("test: database");
        let _v = streaming(&db, queued);
        panic!("test: with a stream open");
    });
    assert!(panicked.is_err());
    assert_all_there(data, queued);
}

/// The collection `v` holds the point written and the `queued` ones, in the
/// files that a database opened now reads, and nothing has them open.
fn assert_all_there(data: &Path, queued: u64) {
    assert!(!holds_files(data), "closed");
    let db = Database::open(data).expect("test: reopen");
    let v = db.get_vector_collection("v").expect("test: v");
    assert_eq!(v.len() as u64, 1 + queued, "every point queued");
}

fn db_with_batches_of(db: &Database, batch: usize) -> VectorCollection {
    db.create_vector_collection("v", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let v = db.get_vector_collection("v").expect("test: v");
    v.upsert([point(100)]).expect("test: written");
    v.enable_streaming(StreamingConfig::new(16, batch, 3_600_000))
        .expect("test: stream");
    v
}

/// The last handle dropped writes what waits before it returns, whatever the
/// runtime does: the files are closed, and a database opened at once reads
/// every point.
#[test]
fn the_last_handle_dropped_leaves_nothing_to_write() {
    let ends: [(&str, End); 5] = [
        ("a runtime of one thread", on_a_runtime_of_one_thread),
        ("a worker", on_a_worker),
        ("a full blocking pool", with_the_blocking_pool_full),
        ("a runtime gone", once_the_runtime_is_gone),
        ("a panic", during_a_panic),
    ];
    for (how, end) in ends {
        eprintln!("dropped on, or with, {how}");
        let dir = tempfile::tempdir().expect("test: tempdir");
        end(dir.path(), 5);
    }
}

/// Deletes the collection it hears of, once, from the thread it hears it on.
#[derive(Default)]
struct Deletes(std::sync::OnceLock<std::sync::Weak<Database>>);

impl crate::DatabaseObserver for Deletes {
    fn on_upsert(&self, collection: &str, _count: usize) {
        if let Some(db) = self.0.get().and_then(std::sync::Weak::upgrade) {
            let _ = db.delete_collection(collection);
        }
    }
}

/// The observer hears of a streamed batch with nothing held: it may delete
/// the collection, which ends the stream it hears of.
#[test]
fn an_observer_may_delete_the_collection_of_a_streamed_batch() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let runtime = tokio::runtime::Runtime::new().expect("test: runtime");
    let _in = runtime.enter();
    let deletes = std::sync::Arc::new(Deletes::default());
    let db = Database::open_with_observer(dir.path(), deletes.clone()).expect("test: database");
    let db = std::sync::Arc::new(db);
    let v = db_with_batches_of(&db, 1);
    let _ = deletes.0.set(std::sync::Arc::downgrade(&db));
    v.stream_insert(point(1)).expect("test: queued");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while db.get_vector_collection("v").is_some() {
        assert!(std::time::Instant::now() < deadline, "the delete ends");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A stream enabled again goes on with the points of the first, in their
/// order, before those it is sent; neither keeps the collection past its
/// delete.
#[test]
fn a_stream_enabled_again_keeps_the_points_that_wait() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    runtime().block_on(async {
        let v = streaming(&db, 3);
        v.enable_streaming(StreamingConfig::new(16, 4, 3_600_000))
            .expect("test: again");
        v.stream_insert(Point::without_payload(0, vec![0.0, 9.0]))
            .expect("test: queued");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(v.len(), 4, "the point written, and 0, 1, 2");
        let latest = v
            .get(&[0])
            .expect("test: read")
            .remove(0)
            .expect("test: point 0");
        assert_eq!(latest.vector, vec![0.0, 9.0], "the one sent last");
        drop(v);

        db.delete_collection("v").expect("the delete");
        assert!(!holds_files(dir.path()), "closed by the delete");
    });
}

/// Opens the database of the write it hears of, and remembers whether that
/// was refused.
struct Opens(std::path::PathBuf, parking_lot::Mutex<Vec<bool>>);

impl crate::DatabaseObserver for Opens {
    fn on_upsert(&self, _collection: &str, _count: usize) {
        let refused = matches!(
            Database::open(&self.0),
            Err(crate::Error::DatabaseLocked(_))
        );
        self.1.lock().push(refused);
    }
}

/// A database that is dropped writes what its streams still hold, and is
/// locked until it has: none opened meanwhile, in this process or another,
/// writes the same files, or ends the life the points are written in.
#[test]
fn a_dropped_database_is_locked_until_its_streams_are_written() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let runtime = runtime();
    let _in = runtime.enter();
    let opens = std::sync::Arc::new(Opens(
        dir.path().to_path_buf(),
        parking_lot::Mutex::default(),
    ));
    let db = Database::open_with_observer(dir.path(), opens.clone()).expect("test: database");
    drop(streaming(&db, 5));
    opens.1.lock().clear();

    drop(db);

    assert_eq!(*opens.1.lock(), [true], "one batch, the database locked");
    assert_all_there(dir.path(), 5);
}

/// A full queue is written though a batch is longer than it.
#[test]
fn a_full_queue_is_written_whatever_a_batch_is() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let runtime = tokio::runtime::Runtime::new().expect("test: runtime");
    let _in = runtime.enter();
    let db = Database::open(dir.path()).expect("test: database");
    let v = db_with_batches_of(&db, 1000);
    for id in 0..16 {
        v.stream_insert(point(id)).expect("test: queued");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while v.len() < 17 {
        assert!(std::time::Instant::now() < deadline, "{} written", v.len());
        std::thread::sleep(Duration::from_millis(10));
    }
}
