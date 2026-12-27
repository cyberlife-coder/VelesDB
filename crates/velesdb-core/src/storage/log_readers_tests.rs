//! What a consumer read of a log stays in it.

use std::path::Path;

use serde_json::json;
use tempfile::TempDir;

use crate::index::wal_framing::fault;
use crate::storage::append_log::PAYLOAD_LOG;
use crate::storage::wal_cursor::{WalCursor, WalPosition, WalRecord};
use crate::storage::{LogPayloadStorage, LogWalCursor};

fn write(store: &mut LogPayloadStorage, id: u64) {
    let payload = json!({ "n": id });
    store
        .write_rows(&[(id, &payload)], &[])
        .expect("test: written");
}

/// Writes id 2 and takes it back, as a row write another log refuses;
/// `between` runs once the record is in the log.
fn write_and_take_back(store: &mut LogPayloadStorage, between: impl FnOnce()) {
    let (before, start) = (store.positions(&[2]), store.log_place());
    write(store, 2);
    between();
    let written = start..store.log_place();
    store
        .put_back(&before, &[written])
        .expect("test: taken back");
}

fn read(cursor: &LogWalCursor, from: WalPosition) -> Vec<WalRecord> {
    cursor.read_from(from, usize::MAX).expect("test: read")
}

fn log_len(dir: &Path) -> u64 {
    let log = std::fs::metadata(dir.join("payloads.log"));
    log.expect("test: the log").len()
}

/// A consumer that read a record of a write that is then refused goes on
/// from where it is: the write is undone behind the record.
#[test]
fn a_consumer_reads_on_from_a_record_that_was_taken_back() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
    write(&mut store, 1);
    // By another spelling of the directory, and before it reads anything.
    let cursor = LogWalCursor::new(dir.path().join("."));
    cursor.register_consumer();
    let mut seen = Vec::new();
    write_and_take_back(&mut store, || seen = read(&cursor, WalPosition::START));
    assert_eq!(seen.len(), 2, "premise: the record was read");
    write(&mut store, 3);

    let next = seen[1].next;
    let rest = read(&cursor, next);
    assert_eq!(rest.len(), 2, "what undoes id 2, then id 3");
    assert_eq!(rest[0].position, next);
    assert_eq!(read(&cursor, WalPosition::START).len(), 4);
    drop(store);
    let reopened = LogPayloadStorage::new(dir.path()).expect("test: reopen");
    let held = [1, 2, 3].map(|id| reopened.contains(id));
    assert_eq!(held, [true, false, true]);
}

/// With no consumer the records of a refused write leave the log, which a
/// full disk allows; so they do once the cursor of a consumer is gone.
#[test]
fn a_refused_write_is_cut_off_a_log_nobody_reads() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
    write(&mut store, 1);
    let before = log_len(dir.path());
    write_and_take_back(&mut store, || ());
    assert_eq!(log_len(dir.path()), before, "no consumer");

    let cursor = LogWalCursor::new(dir.path());
    let gone = LogWalCursor::new(dir.path());
    let consumer = cursor.register_consumer();
    gone.register_consumer();
    cursor.deregister_consumer(consumer);
    drop(gone);
    write_and_take_back(&mut store, || ());
    assert_eq!(log_len(dir.path()), before, "none left");
}

/// The bytes of a write the log refused, still in the file, are no record.
#[test]
fn a_cursor_reads_no_write_the_log_refused() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = LogPayloadStorage::new(dir.path()).expect("test: open");
    write(&mut store, 1);
    let accepted = log_len(dir.path());
    let cursor = LogWalCursor::new(dir.path());

    let armed = (
        fault::fail_rollbacks(PAYLOAD_LOG),
        fault::fail_next_fsync(PAYLOAD_LOG),
    );
    let payload = json!({ "n": 2 });
    store
        .write_rows(&[(2, &payload)], &[])
        .expect_err("test: refused");
    assert!(log_len(dir.path()) > accepted, "premise: still in the file");
    assert_eq!(read(&cursor, WalPosition::START).len(), 1);
    assert_eq!(cursor.tail_position().offset(), accepted);

    drop(armed);
    write(&mut store, 3);
    assert_eq!(read(&cursor, WalPosition::START).len(), 2);
}
