//! A collection and the task that drains its stream do not keep each other:
//! a delete takes the collection from the task, and the last handle dropped
//! ends it.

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

/// A database dropped with points in a stream: the task writes them, as it
/// did, and then lets the collection go.
#[test]
fn a_stream_writes_what_it_holds_and_ends_with_the_last_handle() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    runtime().block_on(async {
        drop(streaming(&db, 3));
        drop(db);
        for _ in 0..200 {
            if !holds_files(dir.path()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!holds_files(dir.path()), "the task ended");
    });
    let db = Database::open(dir.path()).expect("test: reopen");
    let v = db.get_vector_collection("v").expect("test: v");
    assert_eq!(v.len(), 4, "the points queued are written");
}

/// A stream enabled again replaces the first, which writes nothing more,
/// and neither keeps the collection past its delete.
#[test]
fn a_stream_replaced_lets_the_collection_go() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    runtime().block_on(async {
        let v = streaming(&db, 3);
        v.enable_streaming(StreamingConfig::new(16, 1, 3_600_000))
            .expect("test: again");
        v.stream_insert(point(50)).expect("test: queued");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(v.len(), 2, "the second's point, none of the first's");
        drop(v);

        db.delete_collection("v").expect("the delete");
        assert!(!holds_files(dir.path()), "closed by the delete");
    });
}
