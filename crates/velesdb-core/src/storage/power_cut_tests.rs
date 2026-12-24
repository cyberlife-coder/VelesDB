//! What a store holds after a power cut, a sync of its log having failed
//! before. A sync that fails may drop what it had to write and leave the next
//! one to answer `Ok` without it (`power_cut_hooks`): no record accepted
//! before the failure or after it may be lost for that, nor a refused one
//! come back.

use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

use super::append_log::{PAYLOAD_LOG, VECTOR_LOG};
use super::log_payload::LogPayloadStorage;
use super::mmap::MmapStorage;
use super::power_cut_hooks as power_cut;
use super::traits::{PayloadStorage, VectorStorage};
use crate::index::wal_framing::fault;

const DIM: usize = 4;
const VECTOR: [f32; DIM] = [1.0; DIM];

/// What both stores do in these tests, by id.
trait Store: Sized {
    const LOG: &'static str;
    fn open(dir: &Path) -> Self;
    fn write(&mut self, id: u64) -> std::io::Result<()>;
    fn defer(&mut self, ids: &[u64]);
    fn delete_batch(&mut self, ids: &[u64]) -> std::io::Result<()>;
    fn barrier(&mut self) -> std::io::Result<()>;
    fn held(&self) -> Vec<u64>;
}

impl Store for MmapStorage {
    const LOG: &'static str = VECTOR_LOG;
    fn open(dir: &Path) -> Self {
        Self::new(dir, DIM).expect("test: open")
    }
    fn write(&mut self, id: u64) -> std::io::Result<()> {
        self.store_rows(&[(id, &VECTOR)])
    }
    fn defer(&mut self, ids: &[u64]) {
        let rows: Vec<(u64, &[f32])> = ids.iter().map(|&id| (id, &VECTOR[..])).collect();
        self.store_batch(&rows).expect("test: deferred");
    }
    fn delete_batch(&mut self, ids: &[u64]) -> std::io::Result<()> {
        Self::delete_batch(self, ids)
    }
    fn barrier(&mut self) -> std::io::Result<()> {
        self.flush()
    }
    fn held(&self) -> Vec<u64> {
        self.ids()
    }
}

impl Store for LogPayloadStorage {
    const LOG: &'static str = PAYLOAD_LOG;
    fn open(dir: &Path) -> Self {
        Self::new(dir).expect("test: open")
    }
    fn write(&mut self, id: u64) -> std::io::Result<()> {
        self.write_rows(&[(id, &json!({ "n": id }))], &[])
    }
    fn defer(&mut self, ids: &[u64]) {
        let payloads: Vec<Value> = ids.iter().map(|id| json!({ "n": id })).collect();
        let rows: Vec<(u64, &Value)> = ids.iter().copied().zip(&payloads).collect();
        self.store_batch_deferred(&rows).expect("test: deferred");
    }
    fn delete_batch(&mut self, ids: &[u64]) -> std::io::Result<()> {
        Self::delete_batch(self, ids)
    }
    fn barrier(&mut self) -> std::io::Result<()> {
        self.flush()
    }
    fn held(&self) -> Vec<u64> {
        self.ids()
    }
}

/// A store holding rows 1 (synced) and 2, 3 (deferred), the disk watched.
fn with_deferred_rows<S: Store>() -> (TempDir, power_cut::PowerCut, S) {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = S::open(dir.path());
    let disk = power_cut::watch(dir.path());
    store.write(1).expect("test: row 1");
    store.defer(&[2, 3]);
    (dir, disk, store)
}

fn assert_held_after_the_cut<S: Store>(disk: &power_cut::PowerCut, store: &S, ids: &[u64]) {
    let sorted = |mut ids: Vec<u64>| {
        ids.sort_unstable();
        ids
    };
    assert_eq!(sorted(store.held()), ids, "{}: live", S::LOG);
    let cut = disk.now();
    let reopened = S::open(cut.path());
    assert_eq!(sorted(reopened.held()), ids, "{}: after the cut", S::LOG);
}

/// The barrier of a deferred batch fails, the next one answers `Ok`: it
/// covers the batch, not only what was written since.
fn a_flush_after_a_failed_one_covers_the_deferred_rows<S: Store>() {
    let (_dir, disk, mut store) = with_deferred_rows::<S>();
    let fsync = fault::fail_next_fsync(S::LOG);
    store.barrier().expect_err("test: the sync fails");
    drop(fsync);
    store.barrier().expect("test: the next answers Ok");
    assert_held_after_the_cut(&disk, &store, &[1, 2, 3]);
    store.write(4).expect("test: row 4");
    assert_held_after_the_cut(&disk, &store, &[1, 2, 3, 4]);
}

/// A write refused at its sync takes itself back; the rows deferred before
/// it, which the same sync was to bring to the disk, are written again.
fn a_write_refused_at_its_sync_loses_no_row_around_it<S: Store>() {
    let writes: [fn(&mut S) -> std::io::Result<()>; 2] = [|s| s.write(9), |s| s.delete_batch(&[1])];
    for write in writes {
        let (_dir, disk, mut store) = with_deferred_rows::<S>();
        let fsync = fault::fail_next_fsync(S::LOG);
        write(&mut store).expect_err("test: refused at its sync");
        drop(fsync);
        store.write(4).expect("test: row 4");
        assert_held_after_the_cut(&disk, &store, &[1, 2, 3, 4]);
    }
}

/// While what a failed sync left in doubt cannot be synced, nothing is
/// accepted behind it.
fn a_log_in_doubt_takes_nothing_until_it_is_synced<S: Store>() {
    let (_dir, disk, mut store) = with_deferred_rows::<S>();
    let fsync = fault::fail_next_fsync(S::LOG);
    store.barrier().expect_err("test: the sync fails");
    drop(fsync);
    let again = fault::fail_next_truncate_sync(S::LOG);
    let refused = store.write(4).expect_err("test: the repair's sync fails");
    drop(again);
    assert!(refused.to_string().contains("refuses writes"), "{refused}");
    store.write(5).expect("test: row 5");
    assert_held_after_the_cut(&disk, &store, &[1, 2, 3, 5]);
}

#[test]
fn a_flush_that_answers_ok_covers_what_a_failed_one_did_not() {
    a_flush_after_a_failed_one_covers_the_deferred_rows::<MmapStorage>();
    a_flush_after_a_failed_one_covers_the_deferred_rows::<LogPayloadStorage>();
}

#[test]
fn a_refused_write_leaves_no_hole_before_the_later_ones() {
    a_write_refused_at_its_sync_loses_no_row_around_it::<MmapStorage>();
    a_write_refused_at_its_sync_loses_no_row_around_it::<LogPayloadStorage>();
}

#[test]
fn a_log_whose_repair_fails_refuses_writes_until_it_succeeds() {
    a_log_in_doubt_takes_nothing_until_it_is_synced::<MmapStorage>();
    a_log_in_doubt_takes_nothing_until_it_is_synced::<LogPayloadStorage>();
}

/// The model itself: a dropped record stays off the disk whatever a later
/// sync answers, and one written again is on it.
#[test]
fn a_sync_after_a_failed_one_does_not_cover_what_that_one_dropped() {
    use std::io::Write;

    let dir = TempDir::new().expect("test: temp dir");
    let path = dir.path().join("a.wal");
    let mut file = std::fs::File::options()
        .create(true)
        .append(true)
        .read(true)
        .open(&path)
        .expect("test: open");
    let disk = power_cut::watch(dir.path());
    let on_disk = || std::fs::read(disk.now().path().join("a.wal")).expect("test: read");
    file.write_all(b"one").expect("test: write");
    assert_eq!(on_disk(), b"", "not synced");
    power_cut::synced(&file, false);
    file.write_all(b"two").expect("test: write");
    power_cut::synced(&file, true);
    assert_eq!(on_disk(), b"\0\0\0two", "a hole");
    power_cut::wrote_again(&file, 0..3);
    power_cut::synced(&file, true);
    assert_eq!(on_disk(), b"onetwo");
}
