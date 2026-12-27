//! Tests for `bm25_coverage`: a BM25 snapshot is trusted only where its
//! coverage marker vouches for it, and caught up from the payload log.
//!
//! An older binary indexed a graph's embedded nodes only. It still opens a
//! data directory this one wrote — the snapshot format is the one it knows —
//! and it may write nodes without an embedding there, unindexed, rewriting
//! the snapshot or not. Each case below is one such history.

#![cfg(all(test, feature = "persistence"))]

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::index::bm25_persistence::{
    coverage_path, load_coverage, save_coverage, snapshot_path, Bm25Coverage,
};
use crate::index::bm25_persistence_wal::CTX;
use crate::index::wal_framing::fault;
use crate::index::Bm25Index;
use crate::point::Point;
use crate::storage::{LogPayloadStorage, PayloadStorage};

/// A graph with a payload-only node (1) and an embedded node (3), its BM25
/// snapshot and coverage marker written by a full flush.
fn flushed_graph(dir: &Path) -> Collection {
    let graph = Collection::create_graph_collection(
        PathBuf::from(dir),
        "kge",
        GraphSchema::schemaless(),
        Some(2),
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    graph
        .store_node_payload(1, &json!({ "content": "hello world" }))
        .expect("test: payload-only node");
    graph
        .upsert(vec![Point::new(
            3,
            vec![1.0, 0.0],
            Some(json!({ "content": "other text" })),
        )])
        .expect("test: embedded node");
    graph.flush_full().expect("test: full flush");
    graph
}

/// The snapshot an older writer leaves for that graph: its embedded node
/// only, in the one wire format both binaries read.
fn write_older_snapshot(dir: &Path) {
    let older = Bm25Index::new();
    older.add_document(3, "other text");
    let bytes = postcard::to_allocvec(&older.to_snapshot()).expect("test: serialize");
    std::fs::write(snapshot_path(dir), bytes).expect("test: write snapshot");
}

fn text_hits(col: &Collection, query: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = col
        .text_search(query, 10)
        .expect("test: text search")
        .iter()
        .map(|r| r.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

fn reopen(dir: &Path) -> Collection {
    Collection::open(PathBuf::from(dir)).expect("test: reopen")
}

fn snapshot_version(dir: &Path) -> u32 {
    let bytes = std::fs::read(snapshot_path(dir)).expect("test: snapshot");
    postcard::take_from_bytes::<u32>(&bytes)
        .expect("test: header")
        .0
}

/// A frame older than the payloads: the removal of a text that is stored.
/// No open applies it; one that rebuilds the index empties the WAL
/// ([`rebuilt`]).
fn append_stale_removal(dir: &Path) {
    let wal = crate::index::bm25_persistence_wal::wal_path_for_bm25(dir);
    let appends = crate::index::wal_appender::WalAppender::new();
    crate::index::bm25_persistence_wal::wal_append_remove_document(&mut appends.lock(), &wal, 1)
        .expect("test: stale frame");
}

/// Whether an open rebuilt the index, the frame of [`append_stale_removal`]
/// in its WAL: one that loads the snapshot leaves the WAL to the next flush.
fn rebuilt(dir: &Path) -> bool {
    let wal = crate::index::bm25_persistence_wal::wal_path_for_bm25(dir);
    std::fs::metadata(wal).is_ok_and(|wal| wal.len() == 0)
}

/// Every kind of collection writes the snapshot format an older binary reads:
/// the marker lives beside it, in a file the older binary ignores.
/// The format used to move to version 3 for every kind, which an older
/// binary refused as corrupted.
#[test]
fn the_snapshot_keeps_the_format_older_binaries_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    assert_eq!(snapshot_version(dir.path()), 2, "a graph's snapshot");
    assert!(coverage_path(dir.path()).exists(), "a graph's marker");

    let other = tempfile::tempdir().expect("test: tempdir");
    let vectors = Collection::create(PathBuf::from(other.path()), 2, DistanceMetric::Cosine)
        .expect("test: vector collection");
    vectors
        .upsert(vec![Point::new(
            1,
            vec![1.0, 0.0],
            Some(json!({"content": "vector words"})),
        )])
        .expect("test: upsert");
    vectors.flush_full().expect("test: full flush");
    assert_eq!(snapshot_version(other.path()), 2, "a vector collection's");
    assert!(coverage_path(other.path()).exists(), "and its marker");
}

/// A graph snapshot no marker vouches for — an older binary wrote it, or a
/// crash came between a snapshot and its marker — is rebuilt from the payload
/// store, once: the rebuilt snapshot gets its marker, so the next open loads
/// it and replays its WAL.
#[test]
fn a_graph_snapshot_without_a_marker_is_rebuilt_once() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    write_older_snapshot(dir.path());
    std::fs::remove_file(coverage_path(dir.path())).expect("test: no marker");

    let once = reopen(dir.path());
    assert_eq!(text_hits(&once, "world"), vec![1], "rebuilt");
    assert_eq!(text_hits(&once, "other"), vec![3]);
    assert!(
        coverage_path(dir.path()).exists(),
        "the rebuild is vouched for"
    );
    drop(once);

    append_stale_removal(dir.path());
    let loaded = reopen(dir.path());
    assert!(!rebuilt(dir.path()), "the next open loads the snapshot");
    assert_eq!(text_hits(&loaded, "world"), vec![1]);
}

/// The marker vouches for one snapshot, byte for byte: a snapshot an older
/// binary rewrote over it — without the nodes it never indexed — is not
/// that snapshot, so it is rebuilt.
#[test]
fn a_snapshot_an_older_binary_rewrote_is_rebuilt() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    write_older_snapshot(dir.path());

    let reopened = reopen(dir.path());
    assert_eq!(text_hits(&reopened, "world"), vec![1]);
    assert_eq!(text_hits(&reopened, "other"), vec![3]);
}

/// An older binary that stores a node without an embedding leaves the
/// snapshot and the BM25 WAL as they were — it indexes no such node — so
/// nothing in the index tells of it. The payload log does: every node stored
/// after the position the marker records is indexed again on open.
#[test]
fn nodes_an_older_binary_stored_since_the_snapshot_are_indexed() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    {
        let mut payloads = LogPayloadStorage::new(dir.path()).expect("test: payload store");
        payloads
            .store(5, &json!({ "content": "fresh words" }))
            .expect("test: unindexed node");
        payloads
            .store(1, &json!({ "content": "replaced" }))
            .expect("test: unindexed rewrite");
    }

    let reopened = reopen(dir.path());
    assert_eq!(text_hits(&reopened, "fresh"), vec![5], "a new node");
    assert_eq!(text_hits(&reopened, "replaced"), vec![1], "a rewritten one");
    assert!(
        text_hits(&reopened, "world").is_empty(),
        "its old terms are gone"
    );
    assert_eq!(text_hits(&reopened, "other"), vec![3], "the rest loads");
}

/// The crash window of a rebuild: the WAL emptied, the rebuilt snapshot not
/// yet written. The snapshot on disk is still the untrusted one, so the next
/// open rebuilds again — and the payload store holds every write either
/// recorded.
#[test]
fn a_crash_inside_a_rebuild_rebuilds_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    write_older_snapshot(dir.path());
    drop(reopen(dir.path()));

    // The crash window: the untrusted snapshot, its WAL already emptied.
    write_older_snapshot(dir.path());
    let wal = crate::index::bm25_persistence_wal::wal_path_for_bm25(dir.path());
    assert_eq!(std::fs::metadata(&wal).map_or(0, |m| m.len()), 0);
    let recovered = reopen(dir.path());
    assert_eq!(text_hits(&recovered, "world"), vec![1]);
}

/// A vector collection of two rows, its BM25 snapshot and marker written by
/// a full flush.
fn flushed_vectors(dir: &Path) -> Collection {
    let vectors = Collection::create(PathBuf::from(dir), 2, DistanceMetric::Cosine)
        .expect("test: vector collection");
    vectors
        .upsert(vec![
            Point::new(1, vec![1.0, 0.0], Some(json!({"content": "alpha one"}))),
            Point::new(2, vec![0.0, 1.0], Some(json!({"content": "alpha two"}))),
        ])
        .expect("test: upsert");
    vectors.flush_full().expect("test: full flush");
    vectors
}

/// The rule is that of every kind of collection: a vector collection's
/// snapshot without a marker — 8.2.0's — can lack a text its payload store
/// holds, and is rebuilt.
#[test]
fn a_vector_collection_snapshot_without_a_marker_is_rebuilt() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_vectors(dir.path()));
    let only_one = Bm25Index::new();
    only_one.add_document(1, "alpha one");
    let bytes = postcard::to_allocvec(&only_one.to_snapshot()).expect("test: serialize");
    std::fs::write(snapshot_path(dir.path()), bytes).expect("test: write snapshot");

    assert_eq!(text_hits(&reopen(dir.path()), "alpha"), vec![1, 2]);
}

/// A crash between the payload log and the BM25 WAL: a payload stored and
/// one removed since the snapshot, neither in the BM25 WAL.
#[test]
fn a_crash_between_the_payload_log_and_the_bm25_wal_is_caught_up() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_vectors(dir.path()));
    {
        let mut payloads = LogPayloadStorage::new(dir.path()).expect("test: payload store");
        payloads
            .store(1, &json!({"content": "beta one"}))
            .expect("test: payload 1 replaced");
        payloads.delete(2).expect("test: payload 2 removed");
    }

    let reopened = reopen(dir.path());

    assert_eq!(text_hits(&reopened, "beta"), vec![1]);
    assert_eq!(reopened.storage.text_index.len(), 1, "2 has no text left");
}

/// The BM25 WAL of a snapshot this version wrote, to which 8.2.0 appended
/// behind an entry it left torn: the texts come from the payloads.
#[test]
fn a_bm25_wal_8_2_0_left_torn_is_rebuilt_from_the_payloads() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_vectors(dir.path()));
    let mut wal = vec![19, 0, 0, 0, 0x01, 1, 0, 0];
    wal.extend_from_slice(&[9, 0, 0, 0, 0x02, 2, 0, 0, 0, 0, 0, 0, 0]);
    std::fs::write(dir.path().join("bm25.wal"), wal).expect("test: the WAL");

    assert_eq!(text_hits(&reopen(dir.path()), "alpha"), vec![1, 2]);
}

/// The WAL names ids, the payload store holds the texts. The WAL lacks the
/// newest text when it refused its append, which fails no write; a crash
/// between the snapshot's marker and the emptying of the WAL then has the
/// older WAL replayed over the newer snapshot.
#[test]
fn an_older_log_over_a_newer_snapshot_brings_no_older_text_back() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let vectors = flushed_vectors(dir.path());
    let store = |id, payload| {
        vectors
            .upsert(vec![Point::new(id, vec![1.0, 0.0], payload)])
            .expect("test: a write the BM25 WAL alone may refuse");
    };
    store(1, Some(json!({"content": "older"})));
    store(2, Some(json!({"content": "older"})));
    {
        let _refused = fault::fail_next_flush_after(CTX, 0);
        store(1, Some(json!({"content": "newest"})));
    }
    {
        let _refused = fault::fail_next_flush_after(CTX, 0);
        store(2, None);
    }
    let wal = dir.path().join("bm25.wal");
    let older = std::fs::read(&wal).expect("test: the WAL");
    vectors.flush_full().expect("test: snapshot and marker");
    drop(vectors);
    std::fs::write(&wal, older).expect("test: the crash before the emptying");

    let reopened = reopen(dir.path());

    assert_eq!(text_hits(&reopened, "newest"), vec![1]);
    assert!(text_hits(&reopened, "older").is_empty());
}

/// Nothing in a BM25 WAL is the only copy of anything: one that is corrupt
/// is kept beside, and the index rebuilt.
#[test]
fn a_corrupt_bm25_wal_is_rebuilt_from_the_payloads() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_vectors(dir.path()));
    let whole = |body: &[u8]| crate::index::wal_framing::frame(body).expect("test: a frame");
    let remove_1 = [9, 0, 0, 0, 0x02, 1, 0, 0, 0, 0, 0, 0, 0];
    let mut torn = whole(&[0x02, 2, 0, 0, 0, 0, 0, 0, 0]);
    torn.truncate(9);
    for corrupt in [whole(&[0x7f, 1]), torn] {
        let wal = dir.path().join("bm25.wal");
        let bytes = [&corrupt[..], &remove_1, &remove_1].concat();
        std::fs::write(&wal, &bytes).expect("test: the WAL");

        let reopened = reopen(dir.path());

        assert_eq!(text_hits(&reopened, "alpha"), vec![1, 2]);
        assert!(rebuilt(dir.path()));
        let kept = std::fs::read_dir(dir.path())
            .expect("test: dir")
            .map(|entry| entry.expect("test: entry").path())
            .find(|path| path.to_string_lossy().contains("bm25.wal.unreadable-"))
            .expect("the WAL is kept");
        assert_eq!(std::fs::read(&kept).expect("test: kept"), bytes, "whole");
        std::fs::remove_file(kept).expect("test: next case");
    }
}

/// A marker whose payload log position lies past the end of the log — the
/// log lost its tail since the marker was written — vouches for nothing: the
/// payloads it would have the open catch up on are not all in the log, so
/// the index is rebuilt.
#[test]
fn a_marker_past_the_end_of_the_payload_log_is_rebuilt() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    let marker = load_coverage(dir.path()).expect("test: marker");
    let log_end = LogPayloadStorage::new(dir.path())
        .expect("test: payload store")
        .wal_position();
    save_coverage(dir.path(), &Bm25Coverage::new(marker.snapshot, log_end + 1))
        .expect("test: marker past the log");
    append_stale_removal(dir.path());

    let reopened = reopen(dir.path());
    assert!(rebuilt(dir.path()));
    assert_eq!(text_hits(&reopened, "world"), vec![1]);
    assert_eq!(text_hits(&reopened, "other"), vec![3]);
}

/// The control of the case above: the same marker at the log's end exactly
/// is trusted.
#[test]
fn a_marker_at_the_end_of_the_payload_log_is_trusted() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(flushed_graph(dir.path()));
    let marker = load_coverage(dir.path()).expect("test: marker");
    let log_end = LogPayloadStorage::new(dir.path())
        .expect("test: payload store")
        .wal_position();
    save_coverage(dir.path(), &Bm25Coverage::new(marker.snapshot, log_end))
        .expect("test: marker at the log's end");
    append_stale_removal(dir.path());

    assert_eq!(text_hits(&reopen(dir.path()), "world"), vec![1]);
    assert!(!rebuilt(dir.path()), "loaded");
}

/// A marker that cannot be decoded — torn by a crash mid-write, or
/// overwritten with garbage — vouches for nothing, and the index is rebuilt.
#[test]
fn a_corrupt_or_partial_marker_is_rebuilt() {
    for (case, corrupt) in [
        (
            "partial",
            (|bytes: &[u8]| bytes[..bytes.len() - 1].to_vec()) as fn(&[u8]) -> Vec<u8>,
        ),
        ("garbage", |_: &[u8]| vec![0xFF; 3]),
        ("empty", |_: &[u8]| Vec::new()),
    ] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        drop(flushed_graph(dir.path()));
        let bytes = std::fs::read(coverage_path(dir.path())).expect("test: marker");
        std::fs::write(coverage_path(dir.path()), corrupt(&bytes)).expect("test: corrupt");
        assert!(load_coverage(dir.path()).is_none(), "{case}: no marker");
        append_stale_removal(dir.path());

        let reopened = reopen(dir.path());
        assert!(rebuilt(dir.path()), "{case}");
        assert_eq!(text_hits(&reopened, "world"), vec![1], "{case}");
        assert!(
            load_coverage(dir.path()).is_some(),
            "{case}: the rebuild is vouched for"
        );
    }
}
