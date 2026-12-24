//! A write a store refuses leaves nothing in its log, whichever write it is
//! and wherever it failed: the writes acknowledged after it are read back
//! from a copy of the files taken with no shutdown (a crash), and the
//! refused one is nowhere, live or reopened.

use std::io;
use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

use super::append_log::{PAYLOAD_LOG, VECTOR_LOG};
use super::log_payload::{DurabilityMode, LogPayloadStorage};
use super::mmap::MmapStorage;
use super::traits::{PayloadStorage, VectorStorage};
use crate::hook_guard::Armed;
use crate::index::wal_framing::fault;

const DIM: usize = 4;

/// A fault of a log's append, by the log's name.
type Fault = fn(&'static str) -> Armed;

const WRITE: Fault = fault::fail_next_write;
const FLUSH: Fault = |log| fault::fail_next_flush_after(log, 9);
const EMPTY_FLUSH: Fault = |log| fault::fail_next_flush_after(log, 0);
const FSYNC: Fault = fault::fail_next_fsync;

/// The files of `dir` as a crash leaves them: copied while the store is
/// open, with nothing of a shutdown run.
fn crashed(dir: &Path) -> TempDir {
    let copy = TempDir::new().expect("test: temp dir");
    for entry in std::fs::read_dir(dir).expect("test: read dir") {
        let entry = entry.expect("test: entry");
        std::fs::copy(entry.path(), copy.path().join(entry.file_name())).expect("test: copy");
    }
    copy
}

fn vector(id: u64) -> Vec<f32> {
    let component = u16::try_from(id).map(f32::from);
    vec![component.expect("test: a small id"); DIM]
}

fn payload(id: u64) -> Value {
    json!({ "n": id })
}

/// What a store of either kind holds, by id.
fn vectors_of(store: &MmapStorage) -> Vec<(u64, Vec<f32>)> {
    let mut ids = store.ids();
    ids.sort_unstable();
    ids.into_iter()
        .map(|id| {
            let read = store.retrieve(id).expect("test: read").expect("test: row");
            (id, read)
        })
        .collect()
}

fn payloads_of(store: &LogPayloadStorage) -> Vec<(u64, Value)> {
    let mut ids = store.ids();
    ids.sort_unstable();
    ids.into_iter()
        .map(|id| {
            let read = store.retrieve(id).expect("test: read").expect("test: row");
            (id, read)
        })
        .collect()
}

type VectorWrite = fn(&mut MmapStorage) -> io::Result<()>;
type PayloadWrite = fn(&mut LogPayloadStorage) -> io::Result<()>;

/// Every write of the vector store, with the faults each can meet under
/// `Fsync`: one that defers its barrier only meets that of its write.
const VECTOR_WRITES: [(&str, VectorWrite, &[Fault]); 5] = [
    ("store", |s| s.store(2, &vector(2)), &[WRITE, FLUSH, FSYNC]),
    (
        "overwrite",
        |s| s.store(1, &vector(9)),
        &[WRITE, FLUSH, FSYNC],
    ),
    (
        "store_batch",
        |s| {
            s.store_batch(&[(1, &vector(9)), (2, &vector(2))])
                .map(|_| ())
        },
        &[WRITE],
    ),
    ("delete", |s| s.delete(1), &[WRITE, FLUSH, FSYNC]),
    (
        "delete_batch",
        |s| s.delete_batch(&[1]),
        &[WRITE, FLUSH, FSYNC],
    ),
];

/// Every write of the payload store, with the faults each can meet.
const PAYLOAD_WRITES: [(&str, PayloadWrite, &[Fault]); 6] = [
    (
        "store",
        |s| s.store(2, &payload(2)),
        &[WRITE, FLUSH, EMPTY_FLUSH, FSYNC],
    ),
    (
        "overwrite",
        |s| s.store(1, &payload(9)),
        &[WRITE, FLUSH, EMPTY_FLUSH, FSYNC],
    ),
    (
        "store_batch",
        |s| s.store_batch(&[(1, &payload(9)), (2, &payload(2))]),
        &[WRITE, FLUSH, EMPTY_FLUSH, FSYNC],
    ),
    (
        "store_batch_deferred",
        |s| s.store_batch_deferred(&[(1, &payload(9)), (2, &payload(2))]),
        &[WRITE, FLUSH, EMPTY_FLUSH],
    ),
    (
        "delete",
        |s| s.delete(1),
        &[WRITE, FLUSH, EMPTY_FLUSH, FSYNC],
    ),
    (
        "delete_batch",
        |s| s.delete_batch(&[1]),
        &[WRITE, FLUSH, EMPTY_FLUSH, FSYNC],
    ),
];

#[test]
fn a_refused_vector_write_leaves_nothing_and_hides_no_later_one() {
    for (name, write, faults) in VECTOR_WRITES {
        for (step, fault) in faults.iter().enumerate() {
            let dir = TempDir::new().expect("test: temp dir");
            let mut store = MmapStorage::new(dir.path(), DIM).expect("test: open");
            store.store(1, &vector(1)).expect("test: row 1");
            let before = store.changes().revision();
            let armed = fault(VECTOR_LOG);
            assert!(write(&mut store).is_err(), "{name}, fault {step}: refused");
            drop(armed);
            let changed = store.changes().changed_since(before);
            assert_eq!(changed, Some(vec![]), "{name}, fault {step}: no change");
            let kept = vec![(1, vector(1))];
            assert_eq!(vectors_of(&store), kept, "{name}, fault {step}: live");

            store.store(3, &vector(3)).expect("test: row 3");
            store.store_batch(&[(4, &vector(4))]).expect("test: row 4");
            VectorStorage::flush(&mut store).expect("test: flush");
            let after = [1, 3, 4].map(|id| (id, vector(id))).to_vec();
            let reopened = MmapStorage::new(crashed(dir.path()).path(), DIM).expect("test: reopen");
            assert_eq!(
                vectors_of(&reopened),
                after,
                "{name}, fault {step}: reopened"
            );
        }
    }
}

#[test]
fn a_refused_payload_write_leaves_nothing_and_hides_no_later_one() {
    for (name, write, faults) in PAYLOAD_WRITES {
        for (step, fault) in faults.iter().enumerate() {
            let dir = TempDir::new().expect("test: temp dir");
            let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
            store.store(1, &payload(1)).expect("test: row 1");
            let before = store.changes().revision();
            let armed = fault(PAYLOAD_LOG);
            assert!(write(&mut store).is_err(), "{name}, fault {step}: refused");
            drop(armed);
            let changed = store.changes().changed_since(before);
            assert_eq!(changed, Some(vec![]), "{name}, fault {step}: no change");
            let kept = vec![(1, payload(1))];
            assert_eq!(payloads_of(&store), kept, "{name}, fault {step}: live");

            store.store(3, &payload(3)).expect("test: row 3");
            store.store_batch(&[(4, &payload(4))]).expect("test: row 4");
            let after = [1, 3, 4].map(|id| (id, payload(id))).to_vec();
            assert_eq!(
                payloads_of(&store),
                after,
                "{name}, fault {step}: read back"
            );
            let reopened =
                LogPayloadStorage::new(crashed(dir.path()).path()).expect("test: reopen");
            assert_eq!(
                payloads_of(&reopened),
                after,
                "{name}, fault {step}: reopened"
            );
            store.create_snapshot().expect("test: snapshot");
            let reopened =
                LogPayloadStorage::new(crashed(dir.path()).path()).expect("test: reopen");
            assert_eq!(
                payloads_of(&reopened),
                after,
                "{name}, fault {step}: from a snapshot"
            );
        }
    }
}

/// The double fault: the bytes of a refused write cannot be cut off. A
/// write that followed them would be lost at the next open, so it is
/// refused, until the file could be cut.
#[test]
fn a_vector_log_that_cannot_be_cut_refuses_writes_until_it_can() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = MmapStorage::new(dir.path(), DIM).expect("test: open");
    store.store(1, &vector(1)).expect("test: row 1");
    let uncut = fault::fail_rollbacks(VECTOR_LOG);
    let torn = WRITE(VECTOR_LOG);
    store.store(2, &vector(2)).expect_err("test: refused");
    drop(torn);
    for (name, write, _) in VECTOR_WRITES {
        assert!(
            write(&mut store).is_err(),
            "{name} behind an uncut fragment"
        );
    }
    VectorStorage::flush(&mut store).expect_err("nor is a flush a barrier");
    assert_eq!(vectors_of(&store), vec![(1, vector(1))], "live");
    drop(uncut);

    store.store(3, &vector(3)).expect("test: row 3");
    let reopened = MmapStorage::new(crashed(dir.path()).path(), DIM).expect("test: reopen");
    let after = [1, 3].map(|id| (id, vector(id))).to_vec();
    assert_eq!(vectors_of(&reopened), after, "reopened");
}

#[test]
fn a_payload_log_that_cannot_be_cut_refuses_writes_until_it_can() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
    store.store(1, &payload(1)).expect("test: row 1");
    let uncut = fault::fail_rollbacks(PAYLOAD_LOG);
    let torn = WRITE(PAYLOAD_LOG);
    store.store(2, &payload(2)).expect_err("test: refused");
    drop(torn);
    for (name, write, _) in PAYLOAD_WRITES {
        assert!(
            write(&mut store).is_err(),
            "{name} behind an uncut fragment"
        );
    }
    store
        .create_snapshot()
        .expect_err("nor is a snapshot taken of it");
    assert_eq!(payloads_of(&store), vec![(1, payload(1))], "live");
    drop(uncut);

    store.store(3, &payload(3)).expect("test: row 3");
    let reopened = LogPayloadStorage::new(crashed(dir.path()).path()).expect("test: reopen");
    let after = [1, 3].map(|id| (id, payload(id))).to_vec();
    assert_eq!(payloads_of(&reopened), after, "reopened");
}

/// A deferred batch is acknowledged before it is flushed. A flush that
/// stops inside it keeps the rest for the next one, and a write refused in
/// between takes only itself back.
#[test]
fn a_refused_vector_write_keeps_the_batch_deferred_before_it() {
    for fault in [WRITE, FLUSH, FSYNC] {
        let dir = TempDir::new().expect("test: temp dir");
        let mut store = MmapStorage::new(dir.path(), DIM).expect("test: open");
        store
            .store_batch(&[(1, &vector(1)), (2, &vector(2))])
            .expect("test: deferred");
        let armed = FLUSH(VECTOR_LOG);
        VectorStorage::flush(&mut store).expect_err("test: a flush that stops");
        drop(armed);
        let armed = fault(VECTOR_LOG);
        store.store(3, &vector(3)).expect_err("test: refused");
        drop(armed);

        store.store(4, &vector(4)).expect("test: row 4");
        let reopened = MmapStorage::new(crashed(dir.path()).path(), DIM).expect("test: reopen");
        let after = [1, 2, 4].map(|id| (id, vector(id))).to_vec();
        assert_eq!(vectors_of(&reopened), after);
    }
}

/// Under `None` the payload store holds its records back too.
#[test]
fn a_refused_payload_write_keeps_the_records_held_before_it() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = LogPayloadStorage::new_with_durability(dir.path(), DurabilityMode::None)
        .expect("test: open");
    store.store(1, &payload(1)).expect("test: held");
    let armed = WRITE(PAYLOAD_LOG);
    store.store(2, &payload(2)).expect_err("test: refused");
    drop(armed);
    store.store(3, &payload(3)).expect("test: row 3");
    store.create_snapshot().expect("test: on disk");
    let reopened = LogPayloadStorage::new(crashed(dir.path()).path()).expect("test: reopen");
    let after = [1, 3].map(|id| (id, payload(id))).to_vec();
    assert_eq!(payloads_of(&reopened), after);
}

/// A write that this log accepted and another one refused, taken back while
/// another record is behind it and the disk is full: this log owes what
/// undoes it, takes nothing before, and writes it first.
#[test]
fn a_payload_log_writes_what_it_owes_before_anything_else() {
    type Then = fn(LogPayloadStorage) -> Option<LogPayloadStorage>;
    let write: Then = |mut store| {
        store.store(3, &payload(3)).expect("test: room again");
        Some(store)
    };
    let flush: Then = |mut store| {
        PayloadStorage::flush(&mut store).expect("test: room again");
        Some(store)
    };
    let close: Then = |_| None;
    for (what, then) in [("write", write), ("flush", flush), ("close", close)] {
        let dir = TempDir::new().expect("test: temp dir");
        let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
        store.store(1, &payload(1)).expect("test: row 1");
        let (before, start) = (store.positions(&[1, 2]), store.log_place());
        store
            .store_batch(&[(1, &payload(9)), (2, &payload(2))])
            .expect("test: accepted here");
        let written = start..store.log_place();
        store.store(3, &payload(3)).expect("test: behind it");

        let full = fault::refuse_appends(&[PAYLOAD_LOG]);
        store.put_back(&before, &[written]).expect_err("test: full");
        store.store(4, &payload(4)).expect_err("test: still full");
        drop(full);
        let after = [1, 3].map(|id| (id, payload(id))).to_vec();
        assert_eq!(payloads_of(&store), after, "{what}: live");
        let _open = then(store);
        let reopened = LogPayloadStorage::new(crashed(dir.path()).path()).expect("test: reopen");
        assert_eq!(payloads_of(&reopened), after, "{what}: reopened");
    }
}

/// A store of vectors 1 and 2, its log empty, with a write of 2 and 3 to
/// take back: what they held, and what the write appended.
fn to_take_back(dir: &Path) -> (MmapStorage, impl Fn(&mut MmapStorage) -> io::Result<()>) {
    let mut store = MmapStorage::new(dir, DIM).expect("test: open");
    let rows = [(1, &vector(1)[..]), (2, &vector(2)[..])];
    store.store_rows(&rows).expect("test: rows 1 and 2");
    drop(store);
    let mut store = MmapStorage::new(dir, DIM).expect("test: its log replayed");
    let start = store.log_place();
    store
        .store_rows(&[(2, &vector(9)), (3, &vector(3))])
        .expect("test: accepted here");
    let written = start..store.log_place();
    let before = [(2, Some(vector(2))), (3, None)];
    let put_back =
        move |store: &mut MmapStorage| store.put_back(&before, std::slice::from_ref(&written));
    (store, put_back)
}

/// The vector a write replaced is in the data file alone once the write is
/// cut off the log. The system may have written the refused one there: a
/// power cut finds the one put back.
#[cfg(unix)]
#[test]
fn a_vector_put_back_is_on_the_disk_before_the_log_says_nothing_of_it() {
    use super::power_cut_hooks as power_cut;

    let dir = TempDir::new().expect("test: temp dir");
    let (mut store, put_back) = to_take_back(dir.path());
    let disk = power_cut::watch(dir.path());
    let data = std::fs::File::open(dir.path().join("vectors.dat")).expect("test: data file");
    power_cut::mapped_synced(&data, 0..64);

    put_back(&mut store).expect("test: taken back");
    let after = [1, 2].map(|id| (id, vector(id))).to_vec();
    assert_eq!(vectors_of(&store), after, "live");
    let reopened = MmapStorage::new(disk.now().path(), DIM).expect("test: reopen");
    assert_eq!(vectors_of(&reopened), after, "after the cut");
}

/// A consumer of the log may have read the records: they stay, and what
/// undoes them is written behind.
#[test]
fn a_log_a_consumer_reads_is_not_cut() {
    for consumer in [false, true] {
        let dir = TempDir::new().expect("test: temp dir");
        let (mut store, put_back) = to_take_back(dir.path());
        if consumer {
            store.register_consumer();
        }
        let log = dir.path().join("vectors.wal");
        let written = std::fs::read(&log).expect("test: read");
        put_back(&mut store).expect("test: taken back");
        let now = std::fs::read(&log).expect("test: read");
        assert_eq!(now.len() > written.len(), consumer);
        assert_eq!(now.starts_with(&written), consumer);
        let reopened = MmapStorage::new(crashed(dir.path()).path(), DIM).expect("test: reopen");
        let after = [1, 2].map(|id| (id, vector(id))).to_vec();
        assert_eq!(vectors_of(&reopened), after, "{consumer}");
    }
}

/// A store into a mapping cannot be refused: on a full disk it kills the
/// process. So the disk is asked for the blocks of new vectors before any
/// is written, their log entries included.
#[cfg(target_os = "linux")]
#[test]
fn new_vectors_have_their_blocks_before_anything_is_written() {
    use std::os::unix::fs::MetadataExt;

    let dir = TempDir::new().expect("test: temp dir");
    let mut store = MmapStorage::new(dir.path(), 1024).expect("test: open");
    let data = dir.path().join("vectors.dat");
    let held = || std::fs::metadata(&data).expect("test: stat").blocks() * 512;
    let before = held();
    let rows = vec![vec![1.0; 1024]; 256];
    let batch: Vec<(u64, &[f32])> = (0..).zip(rows.iter().map(Vec::as_slice)).collect();

    let armed = fault::fail_next_write(VECTOR_LOG);
    store.store_rows(&batch).expect_err("test: refused");
    drop(armed);

    let bytes = 256 * 1024 * 4;
    assert!(held() - before >= bytes, "{} of {bytes}", held() - before);
}
