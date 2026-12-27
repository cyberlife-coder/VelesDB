//! A handle kept across the delete of its collection writes nothing, by
//! any write method of any kind of handle: each is refused, naming the
//! collection, and a collection created again under the name keeps its
//! files byte for byte. A delete waits for the write in.
//!
//! The structural half, that every write method enters the gate at all,
//! is `write_gate_tests.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::collection::graph::GraphEdge;
use crate::collection::streaming::{BackpressureError, StreamingConfig};
use crate::collection::{GraphCollection, GraphSchema, VectorCollection};
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::{Database, Error};

/// Long enough for a delete that would not wait to have gone on.
const SETTLE: Duration = Duration::from_millis(200);

/// Every file and directory under `dir`, files with their bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.insert(path.clone(), None);
            out.extend(files(&path));
        } else {
            out.insert(path.clone(), Some(std::fs::read(&path).unwrap_or_default()));
        }
    }
    out
}

/// A write method, named, run on a kept handle: whether it was refused.
type Write<'a, H> = (&'a str, &'a dyn Fn(&H) -> bool);

/// Runs each write on the kept handle and checks that it was refused and
/// that `dir` is as it was, byte for byte.
fn each_refused<H>(handle: &H, dir: &Path, writes: &[Write<'_, H>]) {
    let before = files(dir);
    for (name, write) in writes {
        assert!(write(handle), "{name}: refused as dropped");
        assert!(files(dir) == before, "{name}: the directory is untouched");
    }
}

fn dropped<T: std::fmt::Debug>(result: crate::Result<T>) -> bool {
    matches!(result, Err(Error::CollectionDropped(name)) if name == "c")
}

fn stream_dropped<T: std::fmt::Debug>(result: &Result<T, BackpressureError>) -> bool {
    matches!(result, Err(BackpressureError::CollectionDropped))
}

fn point(id: u64) -> Point {
    Point::new(id, vec![0.1, 0.2, 0.3, 0.4], Some(json!({"n": id})))
}

fn edge(id: u64) -> GraphEdge {
    GraphEdge::new(id, 1, 2, "R").expect("test: edge")
}

/// A vector collection "c" (dimension 4) with points 1 to 3 and an index
/// on `n`, its handle kept; deleted, and created again with another
/// dimension and metric, written and flushed by a new handle.
fn vector_kept_across_a_delete(db: &Database) -> (VectorCollection, VectorCollection) {
    db.create_vector_collection("c", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let old = db.get_vector_collection("c").expect("test: old");
    old.upsert((1..=3).map(point)).expect("test: upsert");
    old.create_index("n").expect("test: index");
    db.delete_collection("c").expect("test: delete");
    db.create_vector_collection_with_options(
        "c",
        8,
        DistanceMetric::Euclidean,
        crate::StorageMode::default(),
    )
    .expect("test: create again");
    let new = db.get_vector_collection("c").expect("test: new");
    new.upsert((100..=101).map(|id| Point::new(id, vec![0.5; 8], Some(json!({"k": 7})))))
        .expect("test: new upsert");
    new.flush().expect("test: new flush");
    (old, new)
}

const VECTOR_WRITES: &[Write<'static, VectorCollection>] = &[
    ("upsert", &|o| dropped(o.upsert([point(9)]))),
    ("upsert_bulk", &|o| dropped(o.upsert_bulk(&[point(9)]))),
    ("upsert_bulk_from_raw", &|o| {
        dropped(o.upsert_bulk_from_raw(&[0.1; 4], &[9], 4, None))
    }),
    ("upsert_metadata", &|o| {
        dropped(o.upsert_metadata([Point::metadata_only(9, json!({"m": 1}))]))
    }),
    ("delete", &|o| dropped(o.delete(&[1]))),
    ("delete_counted", &|o| dropped(o.delete_counted(&[1]))),
    ("create_index", &|o| dropped(o.create_index("m"))),
    ("create_property_index", &|o| {
        dropped(o.create_property_index("L", "p"))
    }),
    ("create_range_index", &|o| {
        dropped(o.create_range_index("L", "p"))
    }),
    ("drop_index", &|o| dropped(o.drop_index("L", "p"))),
    ("drop_secondary_index", &|o| !o.drop_secondary_index("n")),
    ("apply_advanced_config", &|o| {
        dropped(o.apply_advanced_config(Some(Some(3)), None, None))
    }),
    ("reorder_for_locality", &|o| {
        dropped(o.reorder_for_locality())
    }),
    ("compact_storage", &|o| dropped(o.compact_storage())),
    ("rebuild_index", &|o| dropped(o.rebuild_index())),
    ("add_edge", &|o| dropped(o.add_edge(edge(1)))),
    ("remove_edge", &|o| !o.remove_edge(1)),
    ("enable_streaming", &|o| {
        dropped(o.enable_streaming(StreamingConfig::default()))
    }),
    ("stream_insert", &|o| {
        stream_dropped(&o.stream_insert(point(9)))
    }),
    ("stream_insert_batch", &|o| {
        stream_dropped(&o.stream_insert_batch(vec![point(9)]))
    }),
    ("write_back", &|o| dropped(o.inner.write_back([point(9)]))),
    ("store_node_payload", &|o| {
        dropped(o.inner.store_node_payload(9, &json!({})))
    }),
    ("store_node_payloads", &|o| {
        dropped(o.inner.store_node_payloads(&[(9, &json!({}))]))
    }),
    ("add_edges_batch", &|o| {
        dropped(o.inner.add_edges_batch(vec![edge(1)]))
    }),
    ("write_stats_guarded", &|o| {
        dropped(
            o.inner
                .write_stats_guarded(&crate::collection::stats::CollectionStats::default()),
        )
    }),
    ("flush", &|o| dropped(o.flush())),
    ("flush_full", &|o| dropped(o.flush_full())),
];

/// Every write of a vector handle, and of the collection it wraps, kept
/// across a delete and a create of the name.
#[test]
fn every_write_of_a_kept_vector_handle_is_refused_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let (old, new) = vector_kept_across_a_delete(&db);

    each_refused(&old, &dir.path().join("c"), VECTOR_WRITES);

    drop((old, new, db));
    let reopened = Database::open(dir.path()).expect("test: reopen");
    let c = reopened.get_vector_collection("c").expect("test: c");
    assert_eq!(
        (c.dimension(), c.len()),
        (8, 2),
        "the new collection, as written"
    );
}

/// The writes of an `AnyCollection` kept across a delete and a create.
#[test]
fn every_write_of_a_kept_any_collection_is_refused_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("c", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let old = db.get_any_collection("c").expect("test: old");
    db.delete_collection("c").expect("test: delete");
    db.create_vector_collection("c", 4, DistanceMetric::Cosine)
        .expect("test: create again");

    each_refused::<crate::collection::AnyCollection>(
        &old,
        &dir.path().join("c"),
        &[
            ("upsert", &|o| dropped(o.upsert(vec![point(9)]))),
            ("write_back", &|o| dropped(o.write_back(vec![point(9)]))),
            ("add_edge", &|o| dropped(o.add_edge(edge(1)))),
            ("remove_edge", &|o| !o.remove_edge(1)),
            ("flush", &|o| dropped(o.flush())),
        ],
    );
}

/// The writes of a graph handle kept across a delete and a create.
#[test]
fn every_write_of_a_kept_graph_handle_is_refused_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let graph = |db: &Database| {
        db.create_graph_collection("c", GraphSchema::schemaless())
            .expect("test: graph");
        let graph = db.get_graph_collection("c").expect("test: graph");
        graph
            .upsert_node_payloads(&[(1, &json!({})), (2, &json!({}))])
            .expect("test: nodes");
        graph.add_edge(edge(1)).expect("test: edge");
        graph.flush().expect("test: flush");
        graph
    };
    let old = graph(&db);
    db.delete_collection("c").expect("test: delete");
    let _new = graph(&db);

    each_refused::<GraphCollection>(
        &old,
        &dir.path().join("c"),
        &[
            ("upsert_node", &|o| {
                dropped(o.upsert_node(3, &json!({}), None))
            }),
            ("upsert_node_payload", &|o| {
                dropped(o.upsert_node_payload(3, &json!({})))
            }),
            ("upsert_node_payloads", &|o| {
                dropped(o.upsert_node_payloads(&[(3, &json!({}))]))
            }),
            ("add_edge", &|o| dropped(o.add_edge(edge(2)))),
            ("add_edges_batch", &|o| {
                dropped(o.add_edges_batch(vec![edge(2)]))
            }),
            ("remove_edge", &|o| !o.remove_edge(1)),
            ("try_remove_edge", &|o| dropped(o.try_remove_edge(1))),
            ("truncate", &|o| dropped(o.truncate())),
            ("delete", &|o| dropped(o.delete(&[1]))),
            ("delete_counted", &|o| dropped(o.delete_counted(&[1]))),
            ("flush", &|o| dropped(o.flush())),
            ("flush_full", &|o| dropped(o.flush_full())),
        ],
    );
}

/// The writes of a metadata handle kept across a delete: none makes the
/// directory again.
#[test]
fn a_kept_metadata_handle_makes_no_directory_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_metadata_collection("c").expect("test: create");
    let old = db.get_metadata_collection("c").expect("test: old");
    old.upsert([Point::metadata_only(1, json!({"m": 1}))])
        .expect("test: upsert");
    db.delete_collection("c").expect("test: delete");

    each_refused::<crate::collection::MetadataCollection>(
        &old,
        dir.path(),
        &[
            ("upsert", &|o| {
                dropped(o.upsert([Point::metadata_only(2, json!({}))]))
            }),
            ("upsert_metadata", &|o| {
                dropped(o.upsert_metadata([Point::metadata_only(2, json!({}))]))
            }),
            ("delete", &|o| dropped(o.delete(&[1]))),
            ("delete_counted", &|o| dropped(o.delete_counted(&[1]))),
            ("flush", &|o| dropped(o.flush())),
            ("flush_full", &|o| dropped(o.flush_full())),
        ],
    );
    assert!(!dir.path().join("c").exists(), "no directory made again");
}

/// Polls `done` until it holds, failing after a few seconds.
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "test: timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A flush that entered the gate before a delete started holds the
/// delete until it ends, and completes; the handle's next flush, once the
/// collection was created again, is refused and writes nothing. The check
/// and the write of the flush are one critical section: the delete cannot
/// fall between them.
#[test]
fn a_delete_waits_for_the_flush_in_and_the_kept_handle_writes_nothing_after() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.create_vector_collection("c", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let old = db.get_vector_collection("c").expect("test: old");
    old.upsert([point(1)]).expect("test: upsert");
    let life = std::sync::Arc::clone(&old.inner.storage.life);

    std::thread::scope(|scope| {
        // The flush enters the gate, then waits on the config this holds.
        let config = old.inner.storage.config.write();
        let flusher = scope.spawn(|| old.flush());
        wait_until("the flush to enter", || life.writers() == 1);
        let deleter = scope.spawn(|| db.delete_collection("c"));
        wait_until("the delete to reach the gate", || life.is_ending());
        std::thread::sleep(SETTLE);
        assert!(life.is_alive(), "the delete waits for the flush in");
        assert!(!deleter.is_finished());
        drop(config);
        flusher
            .join()
            .expect("test: flusher")
            .expect("the flush in completes");
        deleter
            .join()
            .expect("test: deleter")
            .expect("then the delete");
    });

    assert!(!life.is_alive());
    db.create_vector_collection_with_options(
        "c",
        8,
        DistanceMetric::Euclidean,
        crate::StorageMode::default(),
    )
    .expect("test: create again");
    let new = db.get_vector_collection("c").expect("test: new");
    new.upsert([Point::new(100, vec![0.5; 8], None)])
        .expect("test: new upsert");
    new.flush().expect("test: new flush");
    each_refused::<VectorCollection>(
        &old,
        &dir.path().join("c"),
        &[("flush", &|o| dropped(o.flush()))],
    );
}
