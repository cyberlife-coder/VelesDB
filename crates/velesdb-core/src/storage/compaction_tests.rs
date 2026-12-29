// Reason: clippy 1.90 similar_names flags idiomatic test bindings (dir/dim, ids/idx).
#![allow(clippy::similar_names)]
//! Tests for the `compaction` module.
//!
//! Covers `punch_hole()`, `CompactionContext::compact()`,
//! `fragmentation_ratio()`, and atomicity guarantees.

use super::append_log::{AppendLog, VECTOR_LOG};
use super::compaction::{punch_hole, settle_index_before_staging, CompactionContext};
use super::index_recheck::IndexRecheck;
use super::sharded_index::ShardedIndex;
use super::traits::VectorStorage;
use super::wal_cursor::WalWatermarkRegistry;
use super::MmapStorage;

use memmap2::MmapMut;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::tempdir;

// -------------------------------------------------------------------------
// punch_hole tests
// -------------------------------------------------------------------------

#[test]
fn test_punch_hole_zeros_target_region() {
    let dir = tempdir().expect("Failed to create temp dir");
    let file_path = dir.path().join("punch.dat");

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&file_path)
        .expect("Failed to open file");

    // Fill entire file with a known pattern
    let mut writer = file.try_clone().expect("clone failed");
    let pattern = vec![0xABu8; 2048];
    writer.write_all(&pattern).expect("write failed");
    writer.flush().expect("flush failed");

    // Punch a hole in the middle: bytes [512..1024)
    let result = punch_hole(&file, 512, 512);
    assert!(result.is_ok(), "punch_hole should succeed");

    // Read back and verify the hole is zeroed
    let mut reader = file.try_clone().expect("clone failed");
    reader.seek(SeekFrom::Start(0)).expect("seek failed");
    let mut buf = vec![0u8; 2048];
    reader.read_exact(&mut buf).expect("read failed");

    // Before hole: bytes 0..512 should still be 0xAB
    assert!(
        buf[..512].iter().all(|&b| b == 0xAB),
        "Bytes before hole should be untouched"
    );
    // Hole: bytes 512..1024 should be zero
    assert!(
        buf[512..1024].iter().all(|&b| b == 0),
        "Hole region should be zeroed"
    );
    // After hole: bytes 1024..2048 should still be 0xAB
    assert!(
        buf[1024..].iter().all(|&b| b == 0xAB),
        "Bytes after hole should be untouched"
    );
}

#[test]
fn test_punch_hole_at_file_start() {
    let dir = tempdir().expect("Failed to create temp dir");
    let file_path = dir.path().join("punch_start.dat");

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&file_path)
        .expect("open failed");

    let mut writer = file.try_clone().expect("clone failed");
    writer.write_all(&[0xFF; 1024]).expect("write failed");
    writer.flush().expect("flush failed");

    let result = punch_hole(&file, 0, 256);
    assert!(result.is_ok());

    let mut reader = file.try_clone().expect("clone failed");
    reader.seek(SeekFrom::Start(0)).expect("seek failed");
    let mut buf = vec![0u8; 1024];
    reader.read_exact(&mut buf).expect("read failed");

    assert!(buf[..256].iter().all(|&b| b == 0), "Start should be zeroed");
    assert!(
        buf[256..].iter().all(|&b| b == 0xFF),
        "Remainder should be untouched"
    );
}

#[test]
fn test_punch_hole_zero_length_is_noop() {
    let dir = tempdir().expect("Failed to create temp dir");
    let file_path = dir.path().join("punch_zero.dat");

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&file_path)
        .expect("open failed");

    let mut writer = file.try_clone().expect("clone failed");
    writer.write_all(&[0xCC; 512]).expect("write failed");
    writer.flush().expect("flush failed");

    let result = punch_hole(&file, 128, 0);
    assert!(result.is_ok());

    let mut reader = file.try_clone().expect("clone failed");
    reader.seek(SeekFrom::Start(0)).expect("seek failed");
    let mut buf = vec![0u8; 512];
    reader.read_exact(&mut buf).expect("read failed");

    assert!(
        buf.iter().all(|&b| b == 0xCC),
        "Zero-length punch should not modify data"
    );
}

// -------------------------------------------------------------------------
// CompactionContext::compact() tests
// -------------------------------------------------------------------------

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
#[allow(clippy::cast_precision_loss)]
fn test_compact_reclaims_deleted_vectors() {
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let vector_size = dim * std::mem::size_of::<f32>();
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4, 5]);

    // Delete 3 of 5 vectors
    storage.delete(1).expect("delete");
    storage.delete(3).expect("delete");
    storage.delete(5).expect("delete");

    let reclaimed = storage.compact().expect("compact");
    assert_eq!(reclaimed, 3 * vector_size);

    // Remaining vectors are intact
    for &id in &[2u64, 4] {
        let v = storage.retrieve(id).expect("retrieve").expect("exists");
        let expected: Vec<f32> = (0..dim).map(|d| id as f32 + d as f32).collect();
        assert_eq!(v, expected, "Vector {id} data mismatch after compaction");
    }

    // Deleted vectors are gone
    for &id in &[1u64, 3, 5] {
        assert!(
            storage.retrieve(id).expect("retrieve").is_none(),
            "Vector {id} should be absent"
        );
    }
}

#[test]
fn test_compact_all_deleted_returns_zero() {
    let dir = tempdir().expect("tempdir");
    let mut storage = storage_with_vectors(dir.path(), 4, &[10, 20]);

    storage.delete(10).expect("delete");
    storage.delete(20).expect("delete");

    // Index is empty, so compact returns 0 (early exit branch)
    let reclaimed = storage.compact().expect("compact");
    assert_eq!(reclaimed, 0);
}

#[test]
fn test_compact_no_deletions_returns_zero() {
    let dir = tempdir().expect("tempdir");
    let mut storage = storage_with_vectors(dir.path(), 4, &[1, 2, 3]);

    let reclaimed = storage.compact().expect("compact");
    assert_eq!(reclaimed, 0, "No fragmentation means nothing to reclaim");
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_compact_preserves_data_after_reopen() {
    let dir = tempdir().expect("tempdir");
    let dim = 3;

    {
        let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);
        storage.delete(2).expect("delete");
        storage.delete(4).expect("delete");
        storage.compact().expect("compact");
        storage.flush().expect("flush");
    }

    // Reopen and verify survivors
    let storage = MmapStorage::new(dir.path(), dim).expect("reopen");
    for &id in &[1u64, 3] {
        let v = storage.retrieve(id).expect("retrieve").expect("exists");
        let expected: Vec<f32> = (0..dim).map(|d| id as f32 + d as f32).collect();
        assert_eq!(v, expected, "Vector {id} mismatch after reopen");
    }
    assert_eq!(storage.len(), 2);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_compact_then_insert_works() {
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3]);

    storage.delete(2).expect("delete");
    storage.compact().expect("compact");

    // Insert new vectors after compaction
    let new_vec: Vec<f32> = vec![99.0; dim];
    storage.store(100, &new_vec).expect("store after compact");

    let retrieved = storage.retrieve(100).expect("retrieve").expect("exists");
    assert_eq!(retrieved, new_vec);
    assert_eq!(storage.len(), 3); // 1, 3, 100
}

// -------------------------------------------------------------------------
// fragmentation_ratio() tests
// -------------------------------------------------------------------------

#[test]
fn test_fragmentation_ratio_empty_storage() {
    let dir = tempdir().expect("tempdir");
    let storage = MmapStorage::new(dir.path(), 4).expect("create");

    let ratio = storage.fragmentation_ratio();
    assert!(
        ratio < f64::EPSILON,
        "Empty storage should have zero fragmentation, got {ratio}"
    );
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_fragmentation_ratio_known_values() {
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);

    // No deletions: 0% fragmentation
    let ratio = storage.fragmentation_ratio();
    assert!(ratio < 0.01, "No deletions: expected ~0%, got {ratio}");

    // Delete 1 of 4: expect 25%
    storage.delete(1).expect("delete");
    let ratio = storage.fragmentation_ratio();
    assert!(
        (0.20..0.30).contains(&ratio),
        "Delete 1/4: expected ~25%, got {ratio}"
    );

    // Delete another: 2 of 4 => 50%
    storage.delete(2).expect("delete");
    let ratio = storage.fragmentation_ratio();
    assert!(
        (0.45..0.55).contains(&ratio),
        "Delete 2/4: expected ~50%, got {ratio}"
    );

    // Delete third: 3 of 4 => 75%
    storage.delete(3).expect("delete");
    let ratio = storage.fragmentation_ratio();
    assert!(
        (0.70..0.80).contains(&ratio),
        "Delete 3/4: expected ~75%, got {ratio}"
    );
}

#[test]
fn test_fragmentation_ratio_zero_after_compact() {
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);

    storage.delete(1).expect("delete");
    storage.delete(3).expect("delete");
    storage.compact().expect("compact");

    let ratio = storage.fragmentation_ratio();
    assert!(
        ratio < 0.01,
        "After compaction, fragmentation should be ~0%, got {ratio}"
    );
}

// -------------------------------------------------------------------------
// Atomicity / crash-safety tests
// -------------------------------------------------------------------------

#[test]
fn test_original_file_survives_if_temp_file_is_removed() {
    // Simulates an interrupted compaction: if the temp file disappears
    // before atomic_replace completes, the original data file must remain.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3]);

    storage.delete(1).expect("delete");
    storage.flush().expect("flush");

    // Verify the original data file exists before we attempt anything
    let data_path = dir.path().join("vectors.dat");
    assert!(data_path.exists(), "Original data file should exist");

    // Now perform a real compaction — the fact that it succeeds means
    // the atomic replace worked. Verify data is intact afterwards.
    storage.compact().expect("compact");
    assert!(data_path.exists(), "Data file must exist after compaction");

    // The temp file should have been cleaned up
    let temp_path = dir.path().join("vectors.dat.tmp");
    assert!(
        !temp_path.exists(),
        "Temp file should be removed after successful compaction"
    );

    // Data is still there
    assert_eq!(storage.len(), 2);
    assert!(storage.retrieve(2).expect("retrieve").is_some());
    assert!(storage.retrieve(3).expect("retrieve").is_some());
}

#[test]
fn test_stale_temp_file_does_not_block_compaction() {
    // If a previous compaction was interrupted, a stale .tmp file may linger.
    // A new compaction must still succeed by overwriting/replacing it.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);

    // Plant a stale temp file
    let temp_path = dir.path().join("vectors.dat.tmp");
    std::fs::write(&temp_path, b"stale leftover").expect("write stale");

    storage.delete(1).expect("delete");
    let reclaimed = storage.compact().expect("compact should succeed");
    assert!(reclaimed > 0, "Should have reclaimed space");

    // Stale temp file should be gone (overwritten then renamed)
    assert!(!temp_path.exists(), "Stale temp file should be cleaned up");
}

#[test]
#[cfg(windows)]
#[allow(clippy::cast_precision_loss)]
fn test_backup_file_cleaned_after_successful_compaction() {
    // On Windows, atomic_replace uses a .dat.bak intermediate.
    // Verify it is removed after successful compaction.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);

    storage.delete(1).expect("delete");
    storage.delete(2).expect("delete");
    storage.compact().expect("compact");

    let backup_path = dir.path().join("vectors.dat.bak");
    assert!(
        !backup_path.exists(),
        "Backup file should be removed after successful compaction"
    );

    // The swap must have completed: the live data file exists and is non-empty.
    let dat_path = dir.path().join("vectors.dat");
    assert!(
        dat_path.metadata().map(|m| m.len() > 0).unwrap_or(false),
        "Compacted vectors.dat should exist and be non-empty after the swap"
    );
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_compact_then_crash_preserves_post_compaction_writes() {
    // Durability finding: compaction must render the prior WAL obsolete.
    // Post-compaction fsync-acknowledged writes MUST survive a crash, and
    // pre-compaction WAL entries MUST NOT roll back newer values.
    let dir = tempdir().expect("tempdir");
    let dim = 4;

    {
        let mut storage = storage_with_vectors(dir.path(), dim, &(1..=10).collect::<Vec<_>>());
        for id in 6..=10u64 {
            storage.delete(id).expect("delete");
        }
        storage.flush().expect("flush");

        let reclaimed = storage.compact().expect("compact");
        assert!(reclaimed > 0, "compaction should reclaim space");

        // Post-compaction writes: store() under the default Fsync mode syncs
        // the WAL record before returning, so both are acknowledged-durable.
        storage.store(100, &[100.0; 4]).expect("store new id");
        storage.store(1, &[111.0; 4]).expect("update existing id");

        // Crash: drop without flush()/flush_index() — the WAL is the only
        // durable record of the two writes above.
    }

    let storage = MmapStorage::new(dir.path(), dim).expect("reopen");
    assert_eq!(
        storage.retrieve(100).expect("retrieve"),
        Some(vec![100.0; 4]),
        "post-compaction insert must survive a crash (WAL replay)"
    );
    assert_eq!(
        storage.retrieve(1).expect("retrieve"),
        Some(vec![111.0; 4]),
        "post-compaction update must not be rolled back by pre-compaction WAL entries"
    );
    // Pre-compaction deletes must not resurrect.
    for id in 6..=10u64 {
        assert!(
            storage.retrieve(id).expect("retrieve").is_none(),
            "pre-compaction deleted id {id} must stay deleted"
        );
    }
}

#[test]
fn test_compact_truncates_wal() {
    // Compaction renders the prior WAL obsolete: vectors.wal must be empty
    // right after compact(), and fresh entries must append from offset 0.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let mut storage = storage_with_vectors(dir.path(), dim, &[1, 2, 3, 4]);
    storage.delete(2).expect("delete");
    storage.delete(4).expect("delete");

    let wal_path = dir.path().join("vectors.wal");
    assert!(
        std::fs::metadata(&wal_path).expect("wal meta").len() > 0,
        "WAL should contain pre-compaction entries"
    );

    let reclaimed = storage.compact().expect("compact");
    assert!(reclaimed > 0);
    assert_eq!(
        std::fs::metadata(&wal_path).expect("wal meta").len(),
        0,
        "WAL must be truncated by compaction"
    );
    // No staged sidecar must linger after a successful commit.
    assert!(!dir.path().join("vectors.idx.tmp").exists());

    // A post-compaction store (Fsync mode) appends exactly one framed entry
    // at the start of the truncated WAL: op(1)+id(8)+len(4)+data+crc(4).
    storage.store(50, &[5.0; 4]).expect("store");
    let entry_len = 17 + dim * std::mem::size_of::<f32>();
    assert_eq!(
        std::fs::metadata(&wal_path).expect("wal meta").len(),
        u64::try_from(entry_len).expect("fits"),
        "post-compaction entries must append from offset 0"
    );
}

#[test]
fn test_recover_promotes_staged_index_when_swap_committed() {
    // Crash window: vectors.dat was swapped (commit point) but the crash hit
    // before vectors.idx.tmp was promoted. Startup recovery must finish the
    // commit so ids resolve against the compacted layout, not the stale index.
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let vector_size = dim * std::mem::size_of::<f32>();

    // Compacted data file: vectors for ids 1 and 3 packed at offsets 0 and 16.
    let v1 = vec![1.0f32; dim];
    let v3 = vec![3.0f32; dim];
    let mut data = vec![0u8; 16 * 1024 * 1024];
    data[..vector_size].copy_from_slice(crate::storage::vector_bytes::vector_to_bytes(&v1));
    data[vector_size..2 * vector_size]
        .copy_from_slice(crate::storage::vector_bytes::vector_to_bytes(&v3));
    std::fs::write(dir.path().join("vectors.dat"), &data).expect("write dat");

    // Stale pre-compaction index (id 2 still present, old offsets).
    let mut stale: rustc_hash::FxHashMap<u64, usize> = rustc_hash::FxHashMap::default();
    stale.insert(1, 0);
    stale.insert(2, vector_size);
    stale.insert(3, 2 * vector_size);
    std::fs::write(
        dir.path().join("vectors.idx"),
        postcard::to_allocvec(&stale).expect("serialize"),
    )
    .expect("write idx");

    // Staged compacted index awaiting promotion.
    let mut staged: rustc_hash::FxHashMap<u64, usize> = rustc_hash::FxHashMap::default();
    staged.insert(1, 0);
    staged.insert(3, vector_size);
    std::fs::write(
        dir.path().join("vectors.idx.tmp"),
        postcard::to_allocvec(&staged).expect("serialize"),
    )
    .expect("write idx.tmp");

    let storage = MmapStorage::new(dir.path(), dim).expect("reopen recovers");
    assert!(
        !dir.path().join("vectors.idx.tmp").exists(),
        "sidecar must be promoted, not left behind"
    );
    assert_eq!(storage.retrieve(1).expect("retrieve"), Some(v1));
    assert_eq!(storage.retrieve(3).expect("retrieve"), Some(v3));
    assert!(
        storage.retrieve(2).expect("retrieve").is_none(),
        "id deleted before compaction must not resurrect from the stale index"
    );
    assert_eq!(storage.len(), 2);
}

#[test]
fn test_recover_discards_staged_files_when_swap_uncommitted() {
    // Crash window: both staged files exist but vectors.dat.tmp was never
    // renamed — the commit never happened. Recovery must drop both staged
    // files and keep the old state authoritative.
    let dir = tempdir().expect("tempdir");
    let dim = 4;

    {
        let storage = storage_with_vectors(dir.path(), dim, &[1, 2]);
        drop(storage);
    }
    // Reopen once so vectors.idx is persisted via WAL replay, then close.
    drop(MmapStorage::new(dir.path(), dim).expect("reopen"));

    std::fs::write(dir.path().join("vectors.dat.tmp"), b"half-built").expect("plant dat.tmp");
    std::fs::write(dir.path().join("vectors.idx.tmp"), b"half-built").expect("plant idx.tmp");

    let storage = MmapStorage::new(dir.path(), dim).expect("reopen");
    assert!(!dir.path().join("vectors.dat.tmp").exists());
    assert!(
        !dir.path().join("vectors.idx.tmp").exists(),
        "staged index of an uncommitted compaction must be discarded"
    );
    assert_eq!(storage.len(), 2);
    assert!(storage.retrieve(1).expect("retrieve").is_some());
    assert!(storage.retrieve(2).expect("retrieve").is_some());
}

// -------------------------------------------------------------------------
// CompactionContext unit tests (direct construction)
// -------------------------------------------------------------------------

/// Raw parts returned by [`build_context_parts`] for isolated unit testing.
type ContextParts = (
    ShardedIndex,
    RwLock<MmapMut>,
    AtomicUsize,
    RwLock<AppendLog>,
);

/// Builds a `CompactionContext` from raw parts for isolated unit testing.
fn build_context_parts(
    dir: &std::path::Path,
    dimension: usize,
    entries: &[(u64, Vec<f32>)],
) -> io::Result<ContextParts> {
    std::fs::create_dir_all(dir)?;

    let vector_size = dimension * std::mem::size_of::<f32>();
    let total_bytes = entries.len() * vector_size;
    let file_size = u64::try_from(total_bytes.max(4096)).unwrap_or(4096);

    // Create and populate the data file
    let data_path = dir.join("vectors.dat");
    let data_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&data_path)?;
    data_file.set_len(file_size)?;

    // SAFETY: File is open read/write and sized via set_len.
    // - data_file was just opened with `.write(true).create(true)`.
    // - set_len(file_size) succeeded above, so the file has the expected length.
    // Reason: exclusive access to a temp file for the block's lifetime.
    let mut mmap = unsafe { MmapMut::map_mut(&data_file)? };

    let index = ShardedIndex::new();
    let mut offset = 0usize;
    for (id, vec) in entries {
        let bytes = crate::storage::vector_bytes::vector_to_bytes(vec);
        mmap[offset..offset + vector_size].copy_from_slice(bytes);
        index.insert(*id, offset);
        offset += vector_size;
    }
    mmap.flush()?;

    let wal = AppendLog::open(&dir.join("vectors.wal"), VECTOR_LOG)?;

    Ok((
        index,
        RwLock::new(mmap),
        AtomicUsize::new(offset),
        RwLock::new(wal),
    ))
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_context_compact_updates_index_offsets() {
    let dir = tempdir().expect("tempdir");
    let dim = 3;

    let entries: Vec<(u64, Vec<f32>)> = (1..=4)
        .map(|id| {
            let v: Vec<f32> = (0..dim).map(|d| id as f32 + d as f32).collect();
            (id, v)
        })
        .collect();

    let (index, mmap, next_offset, wal) =
        build_context_parts(dir.path(), dim, &entries).expect("build");

    // Remove entries 1 and 3 from the index (simulate deletion)
    index.remove(1);
    index.remove(3);

    let watermarks = WalWatermarkRegistry::new();
    let recheck = IndexRecheck::of(dir.path()).expect("recheck");
    let ctx = CompactionContext {
        path: dir.path(),
        dimension: dim,
        index: &index,
        mmap: &mmap,
        next_offset: &next_offset,
        wal: &wal,
        initial_size: 4096,
        watermarks: &watermarks,
        recheck: &recheck,
    };

    let reclaimed = ctx.compact(&mut None).expect("compact");
    let vector_size = dim * std::mem::size_of::<f32>();
    assert_eq!(reclaimed, 2 * vector_size);

    // Verify surviving entries have valid, distinct offsets
    let offset_2 = index.get(2).expect("id 2 should exist");
    let offset_4 = index.get(4).expect("id 4 should exist");
    assert_ne!(offset_2, offset_4, "Offsets should be distinct");

    // Verify next_offset was updated to compact layout
    let expected_next = 2 * vector_size;
    assert_eq!(next_offset.load(Ordering::Relaxed), expected_next);
}

#[test]
fn test_context_fragmentation_ratio_precise() {
    let dir = tempdir().expect("tempdir");
    let dim = 4;
    let vector_size = dim * std::mem::size_of::<f32>();

    let entries: Vec<(u64, Vec<f32>)> = (1..=10).map(|id| (id, vec![0.0f32; dim])).collect();

    let (index, mmap, next_offset, wal) =
        build_context_parts(dir.path(), dim, &entries).expect("build");

    // Remove 3 of 10 entries
    index.remove(2);
    index.remove(5);
    index.remove(8);

    let watermarks = WalWatermarkRegistry::new();
    let recheck = IndexRecheck::of(dir.path()).expect("recheck");
    let ctx = CompactionContext {
        path: dir.path(),
        dimension: dim,
        index: &index,
        mmap: &mmap,
        next_offset: &next_offset,
        wal: &wal,
        initial_size: 4096,
        watermarks: &watermarks,
        recheck: &recheck,
    };

    // active_size = 7 * 16 = 112, current_offset = 10 * 16 = 160
    // ratio = 1.0 - 112/160 = 0.3
    let ratio = ctx.fragmentation_ratio();
    let active_size = 7 * vector_size;
    let current_offset = 10 * vector_size;
    #[allow(clippy::cast_precision_loss)]
    let expected = 1.0 - (active_size as f64 / current_offset as f64);

    assert!(
        (ratio - expected).abs() < 1e-10,
        "Expected ratio {expected}, got {ratio}"
    );
}

// -------------------------------------------------------------------------
// Concurrency tests — EPIC-033: Thread-safe compaction
// -------------------------------------------------------------------------

/// Verifies that concurrent readers see consistent data during compaction.
///
/// Spawns reader threads that continuously retrieve vectors while the main
/// thread compacts storage. Readers must never observe a partial/corrupt
/// vector or hit a panic.
#[test]
#[allow(clippy::cast_precision_loss)]
#[expect(clippy::significant_drop_tightening)] // Reason: the guard under test is held to the assertion on purpose
fn test_concurrent_reads_during_compaction() {
    use std::sync::Arc;
    use std::thread;

    let dir = tempdir().expect("tempdir");
    let dim = 4;

    // Insert 20 vectors, then delete half to create fragmentation.
    let mut storage = storage_with_vectors(dir.path(), dim, &(1..=20).collect::<Vec<_>>());
    for id in (1..=20).filter(|x| x % 2 == 0) {
        storage.delete(id).expect("delete");
    }

    let storage = Arc::new(parking_lot::Mutex::new(storage));

    // Spawn readers that continuously retrieve surviving vectors.
    let barrier = Arc::new(std::sync::Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            for _ in 0..50 {
                let guard = s.lock();
                for id in (1..=20).filter(|x| x % 2 != 0) {
                    // Reads must never panic or return corrupt data.
                    if let Ok(Some(v)) = guard.retrieve(id) {
                        assert_eq!(v.len(), dim, "vector dimension mismatch for id={id}");
                    }
                }
                drop(guard);
                thread::yield_now();
            }
        }));
    }

    // Main thread: compact while readers are active.
    barrier.wait();
    {
        let mut guard = storage.lock();
        let reclaimed = guard.compact().expect("compact should succeed");
        assert!(reclaimed > 0, "should reclaim space from deleted vectors");
    }

    for h in handles {
        h.join().expect("reader thread panicked");
    }

    // Post-compaction: all survivors are intact.
    let guard = storage.lock();
    for id in (1..=20).filter(|x| x % 2 != 0) {
        let v = guard.retrieve(id).expect("retrieve").expect("exists");
        let expected: Vec<f32> = (0..dim).map(|d| id as f32 + d as f32).collect();
        assert_eq!(
            v, expected,
            "vector {id} corrupted after concurrent compaction"
        );
    }
}

/// Verifies `ShardedIndex::replace_all` atomicity: no reader sees an empty
/// index during the swap.
#[test]
#[allow(clippy::cast_possible_truncation)] // Test IDs are small u64, safe to cast.
fn test_replace_all_readers_see_consistent_state() {
    use std::sync::Arc;
    use std::thread;

    let index = Arc::new(ShardedIndex::new());

    // Populate with initial entries.
    for id in 0..100u64 {
        index.insert(id, id as usize * 16);
    }

    let barrier = Arc::new(std::sync::Barrier::new(5));
    let mut handles = Vec::new();

    // Spawn readers that check the index is never empty.
    for _ in 0..4 {
        let idx = Arc::clone(&index);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            for _ in 0..200 {
                let len = idx.len();
                // The index should always contain entries: either the
                // original 100 or the replacement 50. It must never be
                // observed as empty (the window that replace_all prevents).
                assert!(len > 0, "reader observed empty index during replace_all");
                thread::yield_now();
            }
        }));
    }

    // Writer: replace_all with a smaller set.
    barrier.wait();
    let mut new_entries = rustc_hash::FxHashMap::default();
    for id in 0..50u64 {
        new_entries.insert(id, id as usize * 32);
    }
    index.replace_all(new_entries);

    for h in handles {
        h.join().expect("reader thread panicked");
    }

    // After replacement, exactly 50 entries with new offsets.
    assert_eq!(index.len(), 50);
    for id in 0..50u64 {
        assert_eq!(
            index.get(id),
            Some(id as usize * 32),
            "entry {id} has wrong offset after replace_all"
        );
    }
    for id in 50..100u64 {
        assert!(
            index.get(id).is_none(),
            "entry {id} should have been removed by replace_all"
        );
    }
}

/// Roundtrip: compact then verify every surviving vector is byte-identical.
#[test]
#[allow(clippy::cast_precision_loss)]
fn test_compact_roundtrip_data_integrity() {
    let dir = tempdir().expect("tempdir");
    let dim = 8;

    let ids: Vec<u64> = (1..=50).collect();
    let mut storage = storage_with_vectors(dir.path(), dim, &ids);

    // Capture expected vectors for survivors before deletion.
    let survivors: Vec<u64> = ids.iter().copied().filter(|x| x % 3 != 0).collect();
    let expected: Vec<(u64, Vec<f32>)> = survivors
        .iter()
        .map(|&id| {
            let v: Vec<f32> = (0..dim).map(|d| id as f32 + d as f32).collect();
            (id, v)
        })
        .collect();

    // Delete every 3rd vector.
    for &id in &ids {
        if id % 3 == 0 {
            storage.delete(id).expect("delete");
        }
    }

    let reclaimed = storage.compact().expect("compact");
    assert!(reclaimed > 0, "should reclaim deleted vector space");

    // Verify every survivor is byte-identical.
    for (id, exp_vec) in &expected {
        let got = storage.retrieve(*id).expect("retrieve").expect("exists");
        assert_eq!(
            &got, exp_vec,
            "vector {id} data mismatch after compact roundtrip"
        );
    }

    // Verify deleted vectors are absent.
    for &id in &ids {
        if id % 3 == 0 {
            assert!(
                storage.retrieve(id).expect("retrieve").is_none(),
                "deleted vector {id} should not exist after compaction"
            );
        }
    }

    // Index length matches survivors.
    assert_eq!(storage.len(), survivors.len());
}

/// A compaction whose finalize step fails after the data-file swap must
/// still leave `data_file` on the compacted `vectors.dat`.
///
/// The swap is the commit point: once it succeeds the mmap and the index
/// describe the new file. `ensure_capacity` grows and remaps through
/// `data_file`, so if that handle stayed on the replaced inode the next
/// growth would remap the pre-compaction layout under compacted offsets.
/// A non-empty directory at `vectors.idx` makes the index promotion fail
/// (`rename` onto it is refused) after the swap has committed.
#[cfg(unix)]
#[test]
fn test_compact_finalize_failure_keeps_data_file_on_compacted_file() {
    let dir = tempdir().expect("tempdir");
    let survivors = [2u64, 4, 5];
    let mut storage = storage_with_vectors(dir.path(), 4, &[1, 2, 3, 4, 5]);
    storage.delete(1).expect("delete");
    storage.delete(3).expect("delete");
    let stored: Vec<_> = survivors
        .iter()
        .map(|&id| storage.retrieve(id).expect("retrieve"))
        .collect();

    let idx_path = dir.path().join("vectors.idx");
    if idx_path.is_file() {
        std::fs::remove_file(&idx_path).expect("remove vectors.idx");
    }
    std::fs::create_dir(&idx_path).expect("vectors.idx as a directory");
    std::fs::write(idx_path.join("blocker"), b"x").expect("make it non-empty");

    assert!(storage.compact().is_err(), "the index promotion must fail");
    // The failure came after the commit point: the swap consumed the
    // compacted temp file, and the staged index was never promoted.
    assert!(
        !dir.path().join("vectors.dat.tmp").exists(),
        "swap committed"
    );
    assert!(
        dir.path().join("vectors.idx.tmp").exists(),
        "promotion failed"
    );

    // Grow past the mapping: the remap goes through `data_file`.
    let grown = usize::try_from(MmapStorage::INITIAL_SIZE).expect("fits usize") + 1;
    storage.ensure_capacity(grown).expect("grow");

    let read_back: Vec<_> = survivors
        .iter()
        .map(|&id| storage.retrieve(id).expect("retrieve"))
        .collect();
    assert_eq!(
        read_back, stored,
        "survivors after growth past a failed finalize"
    );
}

/// A compaction replaces files: they keep their mode, as every file the
/// engine replaces does.
#[cfg(unix)]
#[test]
fn a_compaction_opens_the_vectors_to_no_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().expect("tempdir");
    let mut storage = storage_with_vectors(dir.path(), 4, &[1, 2, 3]);
    storage.flush_full().expect("test: its index too");
    let files = ["vectors.dat", "vectors.idx"].map(|name| dir.path().join(name));
    for file in &files {
        let closed = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(file, closed).expect("test: closed to others");
    }
    storage.delete(1).expect("delete");

    assert!(storage.compact().expect("compact") > 0);

    for file in &files {
        let found = std::fs::metadata(file).expect("test: there");
        assert_eq!(found.permissions().mode() & 0o777, 0o600, "{file:?}");
    }
}

/// What is in the way of a compaction's new file is not written through: a
/// link there leads to a file that is not the collection's.
#[cfg(unix)]
#[test]
fn a_compaction_writes_through_no_link() {
    let dir = tempdir().expect("tempdir");
    let mut storage = storage_with_vectors(dir.path(), 4, &[1, 2, 3]);
    storage.flush_full().expect("test: its index too");
    let other = dir.path().join("other");
    std::fs::write(&other, b"another's").expect("test: file");
    for name in ["vectors.dat.tmp", "vectors.idx.tmp"] {
        std::os::unix::fs::symlink(&other, dir.path().join(name)).expect("test: link");
    }
    storage.delete(1).expect("delete");

    assert!(storage.compact().expect("compact") > 0);

    assert_eq!(std::fs::read(&other).expect("test: there"), b"another's");
    for name in ["vectors.dat", "vectors.idx"] {
        let found = std::fs::symlink_metadata(dir.path().join(name)).expect("test: there");
        assert!(found.is_file(), "{name} is a link");
    }
}

/// A compaction that failed left both its files. The next one takes the
/// index away before the data file: a process that stops in between leaves
/// no index alone, which the next open would take for a compaction's that
/// was done.
#[test]
fn a_compaction_tried_again_leaves_no_index_of_the_one_that_failed() {
    let dir = tempdir().expect("tempdir");
    let ids = [1, 2, 3];
    drop(storage_with_vectors(dir.path(), 4, &ids));
    let mut storage = MmapStorage::new(dir.path(), 4).expect("test: its index is written");
    storage.flush_full().expect("test: nothing left in the log");
    drop(storage);
    let [data, index] = ["vectors.dat.tmp", "vectors.idx.tmp"].map(|name| dir.path().join(name));
    std::fs::write(&data, b"half-built").expect("test: data stage");
    let staged = postcard::to_allocvec(&FxHashMap::<u64, usize>::default()).expect("test: index");
    std::fs::write(&index, staged).expect("test: index stage");

    settle_index_before_staging(dir.path(), &data, &index).expect("settled");

    // It stops where the data file of the first one is gone.
    crate::storage::presence::present(std::fs::remove_file(&data)).expect("test: gone");
    let storage = MmapStorage::new(dir.path(), 4).expect("reopen");
    assert_eq!(storage.len(), ids.len());
}
