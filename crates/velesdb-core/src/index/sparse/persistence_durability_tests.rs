//! Power-loss publication and recovery tests for sparse snapshots.

use tempfile::TempDir;

use super::inverted_index::SparseInvertedIndex;
use super::persistence::{
    capture_named, compact, keep_wal_after, load_from_disk, wal_append_upsert, wal_replay,
    write_captured,
};
use super::persistence_wal::appender_in;
use super::types::SparseVector;
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};

fn vector(term: u32, weight: f32) -> SparseVector {
    SparseVector::new(vec![(term, weight)])
}

fn recoverable_case() -> (TempDir, SparseInvertedIndex, Vec<u8>) {
    let dir = TempDir::new().expect("test: temp dir");
    let wal_path = dir.path().join("sparse.wal");
    let index = SparseInvertedIndex::new();

    let first = vector(1, 1.0);
    wal_append_upsert(&wal_path, 1, &first).expect("test: seed WAL");
    index.insert(1, &first);
    compact(dir.path(), &index).expect("test: seed snapshot");

    let second = vector(2, 2.0);
    wal_append_upsert(&wal_path, 2, &second).expect("test: pending WAL");
    index.insert(2, &second);
    let wal_before = std::fs::read(&wal_path).expect("test: read WAL");
    (dir, index, wal_before)
}

fn assert_complete_recovery(dir: &TempDir) {
    let recovered = load_from_disk(dir.path())
        .expect("recovery must succeed")
        .expect("snapshot must exist");
    assert_eq!(recovered.doc_count(), 2);
    assert_eq!(recovered.get_all_postings(1)[0].doc_id, 1);
    assert_eq!(recovered.get_all_postings(2)[0].doc_id, 2);
}

#[test]
fn every_snapshot_temp_sync_failure_preserves_recovery() {
    for completed_syncs in 0..5 {
        let (dir, index, wal_before) = recoverable_case();
        let result = {
            let _fault =
                FaultGuard::inject_after(AtomicWriteBoundary::TemporaryFileSync, completed_syncs);
            compact(dir.path(), &index)
        };
        assert!(result.is_err(), "temp sync {completed_syncs} must fail");
        assert_eq!(
            std::fs::read(dir.path().join("sparse.wal")).unwrap(),
            wal_before
        );
        assert_complete_recovery(&dir);
    }
}

#[test]
fn every_generation_promotion_failure_preserves_recovery() {
    for completed_promotions in 0..5 {
        let (dir, index, wal_before) = recoverable_case();
        let result = {
            let _fault =
                FaultGuard::inject_after(AtomicWriteBoundary::Replacement, completed_promotions);
            compact(dir.path(), &index)
        };
        assert!(
            result.is_err(),
            "promotion {completed_promotions} must fail"
        );
        assert_eq!(
            std::fs::read(dir.path().join("sparse.wal")).unwrap(),
            wal_before
        );
        assert_complete_recovery(&dir);
    }
}

#[cfg(unix)]
#[test]
fn lost_first_manifest_falls_back_to_wal_only() {
    let dir = TempDir::new().expect("test: temp dir");
    let wal_path = dir.path().join("sparse.wal");
    let index = SparseInvertedIndex::new();
    let first = vector(1, 1.0);
    wal_append_upsert(&wal_path, 1, &first).expect("test: seed WAL");
    index.insert(1, &first);

    let result = {
        let _fault = FaultGuard::inject_after(AtomicWriteBoundary::ParentDirectorySync, 4);
        compact(dir.path(), &index)
    };
    assert!(result.is_err(), "manifest directory barrier must fail");

    std::fs::remove_file(dir.path().join("sparse.snapshot")).unwrap();
    let recovered = load_from_disk(dir.path()).unwrap().unwrap();
    assert_eq!(recovered.doc_count(), 1);
    assert_eq!(recovered.get_all_postings(1)[0].doc_id, 1);
}

#[cfg(unix)]
#[test]
fn every_directory_sync_failure_preserves_recovery() {
    for completed_syncs in 0..6 {
        let (dir, index, _) = recoverable_case();
        let result = {
            let _fault =
                FaultGuard::inject_after(AtomicWriteBoundary::ParentDirectorySync, completed_syncs);
            compact(dir.path(), &index)
        };
        assert!(
            result.is_err(),
            "directory sync {completed_syncs} must fail"
        );
        assert_complete_recovery(&dir);
    }
}

#[test]
fn append_after_wal_reset_failure_uses_committed_generation() {
    let (dir, index, _) = recoverable_case();
    let result = {
        let _fault = FaultGuard::inject_after(AtomicWriteBoundary::TemporaryFileSync, 4);
        compact(dir.path(), &index)
    };
    assert!(result.is_err(), "WAL reset sync failure must propagate");

    let third = vector(3, 3.0);
    wal_append_upsert(&dir.path().join("sparse.wal"), 3, &third)
        .expect("next append must rebase the stale WAL");

    let recovered = load_from_disk(dir.path()).unwrap().unwrap();
    assert_eq!(recovered.doc_count(), 3);
    assert_eq!(recovered.get_all_postings(3)[0].doc_id, 3);
}

#[test]
fn stale_wal_generation_is_not_replayed_over_new_snapshot() {
    let (dir, index, stale_wal) = recoverable_case();
    compact(dir.path(), &index).expect("test: publish next generation");

    std::fs::write(dir.path().join("sparse.wal"), stale_wal).expect("test: restore stale WAL");
    assert_complete_recovery(&dir);
}

#[test]
fn wal_append_fsyncs_the_acked_write() {
    // The sparse WAL append path used to `flush()` only, so an acknowledged
    // upsert could sit in the page cache and be lost on power loss — and sparse
    // vectors live nowhere else to rebuild from. It now shares the BM25/edge
    // durability discipline (one `flush` + `sync_all` per acked append), which
    // `count_wal_io` observes as a durability barrier (`syncs`).
    use crate::index::wal_framing::io_counters::count_wal_io;

    let dir = TempDir::new().expect("test: temp dir");
    let wal_path = dir.path().join("sparse.wal");
    let v = vector(7, 1.0);

    let ((), counts) = count_wal_io(&wal_path, || {
        wal_append_upsert(&wal_path, 7, &v).expect("test: append");
    });
    assert_eq!(
        counts.syncs, 1,
        "an acked upsert must be fsynced exactly once"
    );

    let ((), del_counts) = count_wal_io(&wal_path, || {
        crate::index::sparse::persistence::wal_append_delete(&wal_path, 7)
            .expect("test: delete append");
    });
    assert_eq!(
        del_counts.syncs, 1,
        "an acked delete must be fsynced exactly once"
    );
}

/// A compaction whose WAL reset renamed the new file into place and could
/// not sync the directory leaves a WAL whose name may not be on disk: an
/// entry fsynced into it could be lost with it. The next append syncs the
/// directory before it is acknowledged, and is refused while it cannot.
#[cfg(unix)]
#[test]
fn an_append_after_a_reset_whose_directory_sync_failed_syncs_the_directory_first() {
    let (dir, index, _) = recoverable_case();
    let wal = dir.path().join("sparse.wal");
    let failed = {
        let _fault = FaultGuard::inject_after(AtomicWriteBoundary::ParentDirectorySync, 5);
        compact(dir.path(), &index)
    };
    let failed = failed.expect_err("test: the reset fails").to_string();
    assert!(
        failed.contains("durable reset"),
        "test: at the reset: {failed}"
    );

    let refused = {
        let _fault = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
        wal_append_upsert(&wal, 3, &vector(3, 3.0))
    };
    let refused = refused
        .expect_err("the directory still cannot be synced")
        .to_string();
    assert!(refused.contains("refuses appends"), "{refused}");

    wal_append_upsert(&wal, 3, &vector(3, 3.0)).expect("the directory is synced first");
    let recovered = load_from_disk(dir.path()).unwrap().unwrap();
    assert_eq!(recovered.doc_count(), 3);
}

/// The functions that take only a path share the append lock of the
/// file's directory: two appends
/// to one file made through them go one after the other, the second
/// behind the first, whole.
#[test]
fn two_appends_through_the_path_functions_go_one_after_the_other() {
    use crate::index::wal_framing::fault::{self, At};
    use std::sync::mpsc;

    let dir = TempDir::new().expect("test: temp dir");
    let wal = dir.path().join("sparse.wal");
    let second_wal = wal.clone();
    let (waiting_tx, waiting_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();

    let first = fault::run_once_at("sparse WAL", At::LengthRead, move || {
        let second = std::thread::spawn(move || {
            let _contended = fault::on_contended(move || waiting_tx.send(()).unwrap());
            wal_append_upsert(&second_wal, 2, &vector(2, 2.0)).unwrap();
            done_tx.send(()).unwrap();
        });
        waiting_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second append found the shared lock taken");
        drop(second);
    });
    wal_append_upsert(&wal, 1, &vector(1, 1.0)).expect("test: first append");
    drop(first);

    done_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the second append ran");
    let index = SparseInvertedIndex::new();
    assert_eq!(wal_replay(&wal, &index).unwrap(), 2, "two whole entries");
    assert_eq!(index.doc_count(), 2);
}

/// Every id of `ids` is read back by an open, and no other.
fn assert_recovers(dir: &TempDir, ids: &[u64]) {
    let recovered = load_from_disk(dir.path())
        .expect("recovery must succeed")
        .expect("snapshot must exist");
    assert_eq!(recovered.doc_count(), ids.len() as u64);
    for &id in ids {
        let term = u32::try_from(id).expect("test: small id");
        assert_eq!(recovered.get_all_postings(term)[0].doc_id, id);
    }
}

/// A compaction in the three steps a flush runs with the locks released in
/// between — the copy, the snapshot's write and publication, the WAL's
/// rewrite — and appends between them. An open after the publication and
/// before the rewrite replays the WAL from the point the copy holds the
/// entries up to, which the manifest records; one after the rewrite reads
/// its new header. Every acknowledged entry is read back either way.
#[test]
fn a_compaction_in_steps_keeps_the_entries_appended_between_them() {
    let (dir, index, _) = recoverable_case();
    let wal_path = dir.path().join("sparse.wal");
    let captured = capture_named(&mut appender_in(dir.path()).lock(), dir.path(), "", &index)
        .expect("test: the copy");

    wal_append_upsert(&wal_path, 3, &vector(3, 3.0)).expect("test: during the write");
    let generation = write_captured(dir.path(), &captured).expect("test: published");
    wal_append_upsert(&wal_path, 4, &vector(4, 4.0)).expect("test: before the rewrite");
    assert_recovers(&dir, &[1, 2, 3, 4]);

    keep_wal_after(
        &mut appender_in(dir.path()).lock(),
        dir.path(),
        &captured,
        generation,
    )
    .expect("test: the WAL rewritten");
    assert_recovers(&dir, &[1, 2, 3, 4]);
    wal_append_upsert(&wal_path, 5, &vector(5, 5.0)).expect("test: after the rewrite");
    assert_recovers(&dir, &[1, 2, 3, 4, 5]);
}
