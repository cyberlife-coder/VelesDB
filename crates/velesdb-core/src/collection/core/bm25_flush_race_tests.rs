//! A BM25 change racing `flush_full`: the change is appended to the BM25 WAL,
//! then applied in memory, while the flush serializes the index, then
//! truncates the WAL. A change appended before the truncate and applied
//! after the serialization would be in neither, and lost on the next open —
//! for a graph too, whose catch-up re-reads only the payloads stored after
//! the position its marker records. `Collection::flush_bm25_index` holds
//! `text_wal` exclusively across both, every change holds it shared across
//! its own two steps, and these tests pause a change between its steps
//! (`write_hooks`) while a full flush — or, for a delete, the snapshot step
//! alone — runs. The marker's position is read under the same exclusive
//! hold: the last tests stop a row write that a log refuses, and payload
//! writes alone, where a snapshot or another write must not slip in.

#![cfg(all(test, feature = "persistence"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;

use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;

use super::write_hooks::{pause_after_text_wal, pause_before_text_wal};

const WAIT: Duration = Duration::from_secs(10);

/// Runs `write` on its own thread, paused between its BM25 WAL append and
/// its in-memory apply, while `flush_full` runs on another
/// ([`snapshot_during_a_text_change`]).
fn flush_during_a_text_change(collection: &Collection, write: fn(&Collection)) {
    snapshot_during_a_text_change(collection, write, |c| {
        c.flush_full().expect("test: flush_full");
    });
}

/// Runs `write` on its own thread, paused between its BM25 WAL append and
/// its in-memory apply, while `flush` runs on another. Unguarded, a flush
/// reaching the BM25 snapshot finishes it inside the pause; guarded, it
/// waits for the change, so it is given half a second before the change
/// resumes either way.
fn snapshot_during_a_text_change(
    collection: &Collection,
    write: fn(&Collection),
    flush: fn(&Collection),
) {
    let (paused_tx, paused_rx) = mpsc::channel::<()>();
    let (resume_tx, resume_rx) = mpsc::channel::<()>();
    let writer = collection.clone();
    let writer = std::thread::spawn(move || {
        let _hook = pause_after_text_wal(move || {
            paused_tx.send(()).expect("test: paused");
            let _ = resume_rx.recv_timeout(WAIT);
        });
        write(&writer);
    });
    paused_rx
        .recv_timeout(WAIT)
        .expect("test: the change paused");

    let (flushed_tx, flushed_rx) = mpsc::channel::<()>();
    let flusher = collection.clone();
    let flusher = std::thread::spawn(move || {
        flush(&flusher);
        let _ = flushed_tx.send(());
    });
    let _ = flushed_rx.recv_timeout(Duration::from_millis(500));
    resume_tx.send(()).expect("test: resume");
    writer.join().expect("test: writer");
    flusher.join().expect("test: flusher");
}

fn found(collection: &Collection, id: u64) -> bool {
    collection
        .text_search("needle", 10)
        .expect("test: text search")
        .iter()
        .any(|r| r.point.id == id)
}

fn reopened(dir: &Path) -> Collection {
    Collection::open(PathBuf::from(dir)).expect("test: reopen")
}

#[test]
fn a_text_change_racing_a_full_flush_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection
        .upsert([Point::new(
            1,
            vec![1.0, 0.0],
            Some(json!({"content": "hay"})),
        )])
        .expect("test: seed");

    flush_during_a_text_change(&collection, |c| {
        c.upsert([Point::new(
            2,
            vec![0.0, 1.0],
            Some(json!({"content": "needle"})),
        )])
        .expect("test: the racing write");
    });
    assert!(found(&collection, 2), "in memory");
    drop(collection);

    assert!(found(&reopened(dir.path()), 2), "after the reopen");
}

#[test]
fn a_graph_text_change_racing_a_full_flush_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        PathBuf::from(dir.path()),
        "g",
        GraphSchema::schemaless(),
        Some(2),
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    graph
        .store_node_payload(1, &json!({"content": "hay"}))
        .expect("test: seed");

    flush_during_a_text_change(&graph, |g| {
        g.store_node_payload(2, &json!({"content": "needle"}))
            .expect("test: the racing write");
    });
    assert!(found(&graph, 2), "in memory");
    drop(graph);

    assert!(found(&reopened(dir.path()), 2), "after the reopen");
}

/// A delete racing the BM25 snapshot. The delete holds its storage write
/// guards across its BM25 change, so a whole `flush_full` would wait for it
/// at the vector store, before ever reaching the snapshot: the snapshot step
/// runs alone here. And the reopened index itself is read, not a text
/// search, whose admission hides a document left for an id that is no row.
#[test]
fn a_text_delete_racing_the_bm25_snapshot_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"content": "needle"}))),
            Point::new(2, vec![0.0, 1.0], Some(json!({"content": "hay"}))),
        ])
        .expect("test: seed");

    snapshot_during_a_text_change(
        &collection,
        |c| c.delete(&[1]).expect("test: the racing delete"),
        |c| c.flush_bm25_index().expect("test: BM25 snapshot"),
    );
    assert!(!indexed(&collection, 1), "in memory");
    drop(collection);

    assert!(!indexed(&reopened(dir.path()), 1), "after the reopen");
}

/// Whether the BM25 index holds a "needle" document for `id`, whether or
/// not `id` is a row.
fn indexed(collection: &Collection, id: u64) -> bool {
    collection
        .storage
        .text_index
        .score_all("needle")
        .iter()
        .any(|&(hit, _)| hit == id)
}

/// While `flush_full` holds `text_wal` exclusively — serializing the BM25
/// snapshot, syncing it, truncating the WAL — a delete waits for it. It
/// waits holding no storage guard: it takes `text_wal` before its node
/// locks and its storage write guards, so a read of another id is not
/// queued behind it for the length of the snapshot. The test holds the
/// exclusive guard itself, as the flush does, and lets the delete reach it.
#[test]
fn a_delete_waiting_for_a_bm25_snapshot_holds_up_no_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection
        .upsert([
            Point::new(1, vec![1.0, 0.0], Some(json!({"content": "hay"}))),
            Point::new(2, vec![0.0, 1.0], Some(json!({"content": "needle"}))),
        ])
        .expect("test: seed");

    let snapshot = collection.storage.text_wal.write();
    let (queued_tx, queued_rx) = mpsc::channel::<()>();
    let deleter = collection.clone();
    let deleter = std::thread::spawn(move || {
        let _hook = pause_before_text_wal(move || queued_tx.send(()).expect("test: queued"));
        deleter.delete(&[1]).expect("test: the delete");
    });
    queued_rx
        .recv_timeout(WAIT)
        .expect("test: the delete reached text_wal");
    let (read_tx, read_rx) = mpsc::channel();
    let reader = collection.clone();
    let reader = std::thread::spawn(move || {
        let _ = read_tx.send(reader.get(&[2]).expect("test: read"));
    });
    let read = read_rx.recv_timeout(Duration::from_secs(5));
    drop(snapshot);
    deleter.join().expect("test: deleter");
    reader.join().expect("test: reader");

    let read = read.expect("test: a read of another id waited for the BM25 snapshot");
    assert_eq!(read[0].as_ref().map(|p| p.id), Some(2));
    assert!(
        collection.get(&[1]).expect("test: read")[0].is_none(),
        "the delete ran after it"
    );
}

fn row(id: u64, text: &str) -> Point {
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(7, 1.0)]))]);
    let payload = Some(json!({"content": text}));
    Point::with_sparse(id, vec![1.0, 0.0], payload, Some(sparse))
}

fn text_of(collection: &Collection, id: u64) -> serde_json::Value {
    let row = collection
        .get(&[id])
        .expect("test: read")
        .remove(0)
        .expect("test: row");
    row.payload.expect("test: payload")["content"].clone()
}

/// The position a snapshot's marker records is one no refused write takes
/// the payload log back behind. A row write is stopped once its
/// row is stored, its payload in the log, while the snapshot starts; its sparse log
/// then refuses it, and the payload is cut off again. The next write, whose
/// BM25 change the WAL refuses, lands where that payload was: an open finds
/// its text from its payload, which the marker does not cover.
#[test]
fn a_snapshot_waits_for_a_refused_write_to_leave_the_payload_log() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection.upsert([row(1, "hay")]).expect("test: seed");

    let (flushed_tx, flushed_rx) = mpsc::channel();
    let flusher = collection.clone();
    let paused = fault::run_once_at("sparse WAL", fault::At::LengthRead, move || {
        let flusher = std::thread::spawn(move || flusher.flush_bm25_index());
        std::thread::sleep(Duration::from_millis(500));
        flushed_tx.send(flusher).expect("test: flushing");
    });
    let sparse_wal = fault::fail_next_fsync("sparse WAL");
    let refused = collection.upsert([row(2, &"refused ".repeat(20))]);
    drop((paused, sparse_wal));
    assert!(refused.is_err(), "premise: the write is refused");
    let flusher = flushed_rx.recv().expect("test: the snapshot started");
    let snapshot = flusher.join().expect("test: the snapshot");
    snapshot.expect("test: the snapshot succeeds");

    let bm25_wal = fault::fail_next_fsync("BM25 WAL");
    collection
        .upsert([row(3, "needle")])
        .expect("test: acknowledged");
    drop(bm25_wal);
    collection
        .upsert([row(4, &"longer ".repeat(40))])
        .expect("test: the log ends past the refused write");
    drop(collection);

    assert!(found(&reopened(dir.path()), 3), "after the reopen");
}

/// A payload write of a vector collection's rows changes their text under
/// the guards it stores the payloads under: a whole flush lands before both
/// or after both, so a BM25 WAL that refuses the change loses no text.
#[test]
fn a_flush_never_falls_between_a_payload_write_and_its_text() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection
        .upsert([row(1, "hay"), row(2, "straw")])
        .expect("test: seed");

    let flusher = collection.clone();
    let before_text = pause_before_text_wal(move || {
        let flusher = std::thread::spawn(move || flusher.flush_full());
        let done = flusher.join().expect("test: flusher");
        done.expect("test: flush_full");
    });
    let bm25_wal = fault::fail_next_fsync("BM25 WAL");
    collection
        .upsert_metadata([Point::metadata_only(1, json!({"content": "needle"}))])
        .expect("test: acknowledged");
    drop((before_text, bm25_wal));
    assert!(found(&collection, 1), "in memory");
    drop(collection);

    assert!(found(&reopened(dir.path()), 1), "after the reopen");
}

/// Two payload writes of one row leave the text of the payload that stays:
/// the order they change the BM25 index in is the one they store in.
#[test]
fn two_payload_writes_of_a_row_leave_its_text_as_its_payload() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(PathBuf::from(dir.path()), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    collection.upsert([row(1, "hay")]).expect("test: seed");
    let write = |rows: &Collection, text: &str| {
        rows.upsert_metadata([Point::metadata_only(1, json!({"content": text}))])
            .expect("test: a payload write");
    };

    let other = collection.clone();
    let before_text = pause_before_text_wal(move || {
        let other = std::thread::spawn(move || write(&other, "needle"));
        other.join().expect("test: the other write");
    });
    write(&collection, "first");
    drop(before_text);

    let is_needle = |rows: &Collection| text_of(rows, 1) == "needle";
    assert_eq!(found(&collection, 1), is_needle(&collection), "in memory");
    drop(collection);
    let reopened = reopened(dir.path());
    assert_eq!(found(&reopened, 1), is_needle(&reopened), "reopened");
}
