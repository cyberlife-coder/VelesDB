//! TDD tests for BM25 snapshot + WAL persistence (issue #389).
//!
//! These tests define the behavioural contract for the hybrid
//! snapshot/WAL persistence path:
//!
//! 1. Full state round-trips bitwise through `save_snapshot` /
//!    `load_snapshot` (no silent recall loss).
//! 2. A replay of the WAL names every id added or removed since.
//! 3. Corrupted snapshot surfaces an error — never a silent fallback.
//! 4. Absent snapshot falls back to the payload-rebuild path without
//!    raising an error (backward-compat with pre-persistence DBs).
//! 5. `wal_truncate` after snapshot leaves the next open no id to look at.
//! 6. Concurrent adds serialise correctly through the WAL.
//!
//! All tests run single-threaded by repo convention (`--test-threads=1`).

#![allow(clippy::unwrap_used)] // tests: .unwrap()/.expect() is idiomatic

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

use tempfile::tempdir;

use super::bm25::Bm25Index;
use super::bm25_persistence::{load_snapshot, save_snapshot, snapshot_path};
use super::bm25_persistence_wal::{self as wal, wal_path_for_bm25};
use super::wal_appender::WalAppender;
use super::wal_framing;
use crate::error::Result;

/// The append lock of these tests' WAL files: what a collection's writers
/// share for its `bm25.wal`.
static APPENDS: WalAppender = WalAppender::new();

fn wal_append_add_document(wal_path: &Path, id: u64, text: &str) -> Result<()> {
    wal::wal_append_add_document(&mut APPENDS.lock(), wal_path, id, text)
}

fn wal_append_remove_document(wal_path: &Path, id: u64) -> Result<()> {
    wal::wal_append_remove_document(&mut APPENDS.lock(), wal_path, id)
}

fn wal_truncate(wal_path: &Path) -> Result<()> {
    wal::wal_truncate(&mut APPENDS.lock(), wal_path)
}

/// The ids the WAL names.
fn wal_replay(wal_path: &Path) -> Vec<u64> {
    let replay = wal::wal_replay(&mut APPENDS.lock(), wal_path).expect("test: wal_replay");
    match replay {
        wal::Replay::Named(ids) => ids,
        wal::Replay::Untrusted => panic!("test: a WAL that is read to its end"),
    }
}

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

/// Fixed corpus used by several tests — all documents share enough
/// overlap to exercise the inverted index.
fn sample_corpus() -> Vec<(u64, &'static str)> {
    vec![
        (1, "rust programming language systems"),
        (2, "python programming data science"),
        (3, "java programming enterprise"),
        (4, "rust memory safety concurrency"),
        (5, "typescript programming web frontend"),
    ]
}

/// Convenience: sorts a query result by `doc_id` so that comparisons
/// are deterministic under stable-sort.
fn sort_by_id(mut results: Vec<(u64, f32)>) -> Vec<(u64, f32)> {
    results.sort_by_key(|(id, _)| *id);
    results
}

/// Bitwise float equality via `to_bits` — BM25 scores must round-trip
/// exactly through serialization, not just within an epsilon.
fn assert_bitwise_eq(a: &[(u64, f32)], b: &[(u64, f32)]) {
    assert_eq!(a.len(), b.len(), "result lengths differ: {a:?} vs {b:?}");
    for (lhs, rhs) in a.iter().zip(b.iter()) {
        assert_eq!(lhs.0, rhs.0, "ids differ: {a:?} vs {b:?}");
        assert_eq!(
            lhs.1.to_bits(),
            rhs.1.to_bits(),
            "score bits differ for id {}: {:?} vs {:?}",
            lhs.0,
            lhs.1,
            rhs.1
        );
    }
}

// ---------------------------------------------------------------------------
// Test 1 — snapshot round-trip
// ---------------------------------------------------------------------------

#[test]
fn test_save_load_snapshot_roundtrip() {
    let dir = tempdir().unwrap();
    let index = Bm25Index::new();
    for (id, text) in sample_corpus() {
        index.add_document(id, text);
    }

    save_snapshot(dir.path(), &index).expect("save_snapshot");

    let loaded = load_snapshot(dir.path())
        .expect("load_snapshot")
        .expect("snapshot file should exist")
        .index;

    assert_eq!(loaded.len(), index.len(), "doc_count should match");
    for query in ["rust", "programming", "python", "web"] {
        let original = sort_by_id(index.search(query, 10));
        let round_trip = sort_by_id(loaded.search(query, 10));
        assert_bitwise_eq(&original, &round_trip);
    }
}

// ---------------------------------------------------------------------------
// Tests 2 to 4 — what a replay gives: the ids named, added or removed
// ---------------------------------------------------------------------------

#[test]
fn test_wal_replay_names_every_id_added_or_removed() {
    let dir = tempdir().unwrap();
    let wal_path = wal_path_for_bm25(dir.path());
    for (id, text) in sample_corpus() {
        wal_append_add_document(&wal_path, id, text).unwrap();
    }
    wal_append_remove_document(&wal_path, 2).unwrap();
    wal_append_remove_document(&wal_path, 40).unwrap();

    assert_eq!(wal_replay(&wal_path), [1, 2, 3, 4, 5, 2, 40]);
}

// ---------------------------------------------------------------------------
// Test 5 — absent snapshot returns Ok(None) (backward-compat)
// ---------------------------------------------------------------------------

#[test]
fn test_no_snapshot_falls_back_to_payload_rebuild() {
    let dir = tempdir().unwrap();
    // No files at all in `dir`.
    let result = load_snapshot(dir.path()).expect("load_snapshot should not error on missing file");
    assert!(
        result.is_none(),
        "absent snapshot must signal the caller to run the legacy rebuild path"
    );

    // WAL-only also loads cleanly (zero entries).
    let wal_path = wal_path_for_bm25(dir.path());
    assert!(wal_replay(&wal_path).is_empty());
}

// ---------------------------------------------------------------------------
// Test 6 — corrupt snapshot surfaces Err (no silent data loss)
// ---------------------------------------------------------------------------

#[test]
fn test_corrupted_snapshot_surfaces_error_without_silent_data_loss() {
    let dir = tempdir().unwrap();
    let path = snapshot_path(dir.path());

    // Write garbage bytes — no legitimate postcard payload begins with
    // these high-value byte sequences.
    std::fs::write(&path, b"\xFF\x00\xAA\xBB\xCC\xDE\xAD\xBE\xEF\x42\x17").unwrap();

    let result = load_snapshot(dir.path());
    match result {
        Err(err) => {
            let msg = err.to_string().to_lowercase();
            assert!(
                msg.contains("bm25") || msg.contains("snapshot"),
                "error message should identify BM25 or snapshot context: {msg}"
            );
        }
        Ok(_) => {
            panic!("corrupt snapshot MUST surface as Err, never Ok(None) (issue #618 learning)")
        }
    }
}

// ---------------------------------------------------------------------------
// Test 7 — snapshot truncates WAL so next open replays zero entries
// ---------------------------------------------------------------------------

#[test]
fn test_wal_append_then_save_snapshot_truncates_wal() {
    let dir = tempdir().unwrap();
    let wal_path = wal_path_for_bm25(dir.path());

    let index = Bm25Index::new();
    for (id, text) in sample_corpus() {
        wal_append_add_document(&wal_path, id, text).unwrap();
        index.add_document(id, text);
    }
    assert!(wal_path.exists(), "WAL file should exist after appends");
    let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
    assert!(
        wal_len_before > 0,
        "WAL should be non-empty before snapshot"
    );

    save_snapshot(dir.path(), &index).unwrap();
    wal_truncate(&wal_path).unwrap();

    let wal_len_after = std::fs::metadata(&wal_path).unwrap().len();
    assert_eq!(
        wal_len_after, 0,
        "wal_truncate must reduce WAL to zero bytes"
    );

    // Next open: the snapshot, and a WAL that names nothing.
    let reloaded = load_snapshot(dir.path())
        .unwrap()
        .expect("snapshot exists")
        .index;
    assert!(wal_replay(&wal_path).is_empty());
    assert_eq!(reloaded.len(), index.len());
}

// ---------------------------------------------------------------------------
// Test 8 — concurrent WAL append preserves every mutation
// ---------------------------------------------------------------------------

const CONCURRENT_THREADS: u64 = 4;
const CONCURRENT_PER_THREAD: u64 = 25;

#[test]
fn test_concurrent_add_document_safe_with_wal_append() {
    let dir = tempdir().unwrap();
    let wal_path = Arc::new(wal_path_for_bm25(dir.path()));

    let thread_count =
        usize::try_from(CONCURRENT_THREADS).expect("CONCURRENT_THREADS fits in usize");
    let barrier = Arc::new(Barrier::new(thread_count));

    let mut handles = Vec::with_capacity(thread_count);
    for t in 0..CONCURRENT_THREADS {
        let wal = Arc::clone(&wal_path);
        let bar = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            bar.wait();
            for i in 0..CONCURRENT_PER_THREAD {
                let id = t * CONCURRENT_PER_THREAD + i;
                let text = format!("concurrent thread{t} doc{i}");
                wal_append_add_document(&wal, id, &text).expect("wal append");
            }
        }));
    }
    for h in handles {
        h.join().expect("thread join");
    }

    let mut named = wal_replay(&wal_path);
    named.sort_unstable();
    let appended: Vec<u64> = (0..CONCURRENT_THREADS * CONCURRENT_PER_THREAD).collect();
    assert_eq!(named, appended, "every append, once");
}

// ---------------------------------------------------------------------------
// Malformed frames — a torn tail is cut, a whole frame that is no entry is not trusted
// ---------------------------------------------------------------------------

/// Appends raw bytes to the WAL, bypassing the encoder.
fn append_raw(wal_path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(wal_path)
        .unwrap();
    f.write_all(bytes).unwrap();
}

/// A zero-filled tail — what a power cut can leave after delayed allocation —
/// is a run of zero length prefixes. Each one has no opcode to read.
#[test]
fn test_wal_replay_skips_zero_filled_tail() {
    let dir = tempdir().unwrap();
    let wal_path = wal_path_for_bm25(dir.path());
    wal_append_add_document(&wal_path, 1, "alpha beta").unwrap();
    append_raw(&wal_path, &[0u8; 4096]);

    assert_eq!(wal_replay(&wal_path), [1]);
}

/// A whole remove frame, with its CRC, whose body cannot hold a point id is
/// no entry: the replay does not skip it, nor read the bytes of the frame
/// after it as a point id. The WAL is set aside whole.
#[test]
fn test_wal_replay_does_not_trust_a_whole_remove_frame_too_short_for_point_id() {
    let dir = tempdir().unwrap();
    let wal_path = wal_path_for_bm25(dir.path());
    wal_append_add_document(&wal_path, 1, "alpha beta").unwrap();
    append_raw(&wal_path, &wal_framing::frame(&[0x02]).unwrap());
    wal_append_add_document(&wal_path, 2, "gamma delta").unwrap();

    let replay = wal::wal_replay(&mut APPENDS.lock(), &wal_path).expect("test: the open goes on");

    assert_eq!(replay, wal::Replay::Untrusted);
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), 0, "set aside");
}
