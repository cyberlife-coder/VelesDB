// Reason: clippy 1.90 similar_names flags idiomatic test bindings (dir/dim, ids/idx).
#![allow(clippy::similar_names)]
//! Crash-safety tests for `vectors.idx` persistence.
//!
//! Audit 2026-06 (cluster C2, finding 3): rewriting `vectors.idx` in place
//! via `File::create` right after compaction durably truncated the WAL left
//! a crash window where the index ends up 0-byte/torn with an empty WAL —
//! the database became permanently unopenable and the vectors unrecoverable.
//! These tests pin the atomic staged-rename persistence and the 0-byte-index
//! open hardening.

use super::traits::VectorStorage;
use super::MmapStorage;

use tempfile::tempdir;

/// Helper: creates a `MmapStorage`, inserts vectors, and returns it.
fn storage_with_vectors(dir: &std::path::Path, dimension: usize, ids: &[u64]) -> MmapStorage {
    let mut storage = MmapStorage::new(dir, dimension).expect("create storage");
    #[allow(clippy::cast_precision_loss)]
    for &id in ids {
        let vector: Vec<f32> = (0..dimension).map(|d| id as f32 + d as f32).collect();
        storage.store(id, &vector).expect("store vector");
    }
    storage.flush().expect("flush");
    storage
}

#[test]
fn test_open_with_zero_byte_idx_replays_wal() {
    // GIVEN the crash footprint of a torn in-place index rewrite from
    // pre-atomic versions (File::create truncated vectors.idx, the process
    // died before the write): a 0-byte vectors.idx next to an intact WAL.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    {
        let storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3]);
        drop(storage); // crash: vectors.idx never written by flush_index
    }
    std::fs::write(dir.path().join("vectors.idx"), b"").expect("plant 0-byte idx");

    // WHEN reopening
    let storage = MmapStorage::new(dir.path(), dim)
        .expect("a 0-byte vectors.idx must be treated as absent, not brick open()");

    // THEN the WAL replay rebuilds every vector.
    for id in [1u64, 2, 3] {
        assert!(
            storage.retrieve(id).expect("retrieve").is_some(),
            "vector {id} must be recovered from the WAL"
        );
    }
    assert_eq!(storage.len(), 3);
}

#[test]
fn test_open_after_compaction_with_torn_idx_does_not_brick() {
    // GIVEN the exact post-compaction crash footprint of the legacy flow:
    // compact() committed (vectors.idx promoted, WAL durably empty), then a
    // redundant in-place File::create rewrite of vectors.idx was interrupted,
    // leaving a 0-byte index, an empty WAL and no repair artifacts.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    {
        let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);
        storage.delete(2).expect("delete");
        storage.delete(4).expect("delete");
        assert!(storage.compact().expect("compact") > 0, "must reclaim");
    }
    std::fs::write(dir.path().join("vectors.idx"), b"").expect("plant torn idx");

    // WHEN reopening — before the atomic-persist fix this failed InvalidData
    // forever (unreadable index, empty WAL, nothing for recovery to promote).
    // THEN open succeeds: the 0-byte file carries no information and is
    // treated as absent. The fixed write path (staged rename, no rewrite
    // after the compaction commit) can no longer produce this footprint.
    let storage = MmapStorage::new(dir.path(), dim).expect("reopen must not brick open()");
    assert_eq!(
        storage.len(),
        0,
        "0-byte idx treated as absent + durably-empty WAL: recovered storage must be empty (no ghost entries) yet openable"
    );
    drop(storage);
}

/// A persist that fails before the rename, or at it, leaves the previous
/// index whole and nothing of its own beside it.
#[test]
fn test_flush_index_that_fails_keeps_the_previous_index() {
    use super::atomic_write::{AtomicWriteBoundary, FaultGuard};

    let dir = tempdir().expect("tempdir");
    let mut storage = storage_with_vectors(dir.path(), 4, &[1, 2]);
    storage.flush_full().expect("flush_full");
    let index = dir.path().join("vectors.idx");
    let before = std::fs::read(&index).expect("vectors.idx");
    storage.store(3, &[1.0; 4]).expect("store vector");

    for boundary in [
        AtomicWriteBoundary::TemporaryFileSync,
        AtomicWriteBoundary::Replacement,
    ] {
        let fault = FaultGuard::inject(boundary);
        storage.flush_index().expect_err("an injected fault");
        drop(fault);
        assert_eq!(std::fs::read(&index).expect("vectors.idx"), before);
        let staged = std::fs::read_dir(dir.path())
            .expect("dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("vectors.idx."))
            .count();
        assert_eq!(staged, 0, "{boundary:?}: a staged file is left");
    }
    drop(storage);
    let storage = MmapStorage::new(dir.path(), 4).expect("reopen");
    assert_eq!(storage.len(), 3, "the WAL holds what the index does not");
}

#[test]
fn test_kill_between_staged_idx_write_and_rename_keeps_old_idx() {
    // GIVEN a storage whose vectors.idx is valid and durable.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    {
        let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3]);
        storage.flush_full().expect("flush_full");
    }
    // AND a kill between the staged write and the rename, by an 8.2.0 build:
    // vectors.idx.new exists (possibly torn), vectors.idx untouched by the
    // interrupted persist.
    std::fs::write(dir.path().join("vectors.idx.new"), [0xAB, 0xCD])
        .expect("plant torn staging file");

    // WHEN reopening.
    let storage = MmapStorage::new(dir.path(), dim).expect("reopen");

    // THEN the previous index is intact and every vector resolves; the torn
    // staging file is never promoted.
    assert_eq!(storage.len(), 3);
    for id in [1u64, 2, 3] {
        assert!(
            storage.retrieve(id).expect("retrieve").is_some(),
            "vector {id} must resolve through the untouched vectors.idx"
        );
    }
}
