//! A refused write is undone whatever state the payloads it replaced are in:
//! what undoes it is copied from the log, never decoded, and a payload the
//! log cannot give back keeps no other id from being undone.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

use super::append_log::PAYLOAD_LOG;
use super::log_payload::{DurabilityMode, LogPayloadStorage};
use super::traits::PayloadStorage;
use crate::index::wal_framing::fault;

/// Rows 1 to 3 are there before the refused write, which adds row 4.
const IDS: [u64; 4] = [1, 2, 3, 4];

fn old(id: u64) -> Value {
    json!({ "old": id })
}

/// Writes `bytes` over the log, `back` bytes before the text of row 2.
fn damage(dir: &Path, back: u64, bytes: &[u8]) {
    let path = dir.join("payloads.log");
    let log = std::fs::read(&path).expect("test: read");
    let text = old(2).to_string();
    let at = log.windows(text.len()).position(|w| w == text.as_bytes());
    let at = at.expect("test: row 2 is in the log") as u64;
    // In place: the store keeps its handles.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("test: open");
    file.seek(SeekFrom::Start(at - back)).expect("test: seek");
    file.write_all(bytes).expect("test: damage");
}

/// Its text is no JSON any more.
const UNDECODABLE: fn(&Path) = |dir| damage(dir, 0, &[1]);
/// Its length runs past the end of the file.
const OUT_OF_REACH: fn(&Path) = |dir| damage(dir, 4, &u32::MAX.to_le_bytes());

/// What a caller reads under each id: a payload, none, or the kind of error.
fn read(store: &LogPayloadStorage) -> Vec<Result<Option<Value>, std::io::ErrorKind>> {
    IDS.map(|id| store.retrieve(id).map_err(|error| error.kind()))
        .to_vec()
}

/// Rows 1 to 3, row 2 then damaged.
fn rows(dir: &Path, durability: DurabilityMode, damage: Option<fn(&Path)>) -> LogPayloadStorage {
    let mut store = LogPayloadStorage::new_with_durability(dir, durability).expect("test: open");
    for id in 1..4 {
        store.store(id, &old(id)).expect("test: rows");
    }
    if let Some(damage) = damage {
        damage(dir);
    }
    store
}

/// Writes every id, lets `between` make the write one that cannot be cut,
/// and takes it back.
fn refuse(
    store: &mut LogPayloadStorage,
    between: impl FnOnce(&mut LogPayloadStorage),
) -> std::io::Result<()> {
    let (before, start) = (store.positions(&IDS), store.log_place());
    let refused = IDS.map(|id| json!({ "refused": id }));
    let batch: Vec<(u64, &Value)> = IDS.into_iter().zip(&refused).collect();
    store.store_batch(&batch).expect("test: accepted here");
    let written = start..store.log_place();
    between(store);
    store.put_back(&before, &[written])
}

const BEHIND: fn(&mut LogPayloadStorage) =
    |store| store.store(7, &json!(7)).expect("test: a record behind it");
const SNAPSHOT: fn(&mut LogPayloadStorage) =
    |store| store.create_snapshot().expect("test: a snapshot");

/// What the store answered once the write was undone is what the next open
/// answers, and none of it is the refused write's.
fn same_after_an_open(store: LogPayloadStorage, dir: &Path, damaged: bool, what: &str) {
    let live = read(&store);
    drop(store);
    let reopened = read(&LogPayloadStorage::new(dir).expect("test: reopen"));
    assert_eq!(reopened, live, "{what}: reopened as it was live");
    let row_2 = if damaged {
        Err(std::io::ErrorKind::InvalidData)
    } else {
        Ok(Some(old(2)))
    };
    let expected = [Ok(Some(old(1))), row_2, Ok(Some(old(3))), Ok(None)];
    assert_eq!(live, expected, "{what}: live");
}

#[test]
fn a_write_is_undone_beside_a_payload_that_does_not_decode() {
    for (how, between) in [("a record behind it", BEHIND), ("a snapshot", SNAPSHOT)] {
        let dir = TempDir::new().expect("test: temp dir");
        let mut store = rows(dir.path(), DurabilityMode::Fsync, Some(UNDECODABLE));
        let undone = refuse(&mut store, between);
        same_after_an_open(store, dir.path(), true, how);
        undone.expect("every byte it needed was there");
    }
}

/// The bytes of one payload cannot be had: the write is undone, which is what
/// the caller asked, and that row is unreadable at the next open as it is now,
/// not the refused write's.
/// Behind a snapshot, whose open does not read the damaged record: one that
/// does stops there.
#[test]
fn a_write_is_undone_beside_a_payload_the_log_cannot_give_back() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = rows(dir.path(), DurabilityMode::Fsync, Some(OUT_OF_REACH));
    let undone = refuse(&mut store, SNAPSHOT);
    same_after_an_open(store, dir.path(), true, "a snapshot");
    undone.expect("the write is undone all the same");
}

/// The disk is full as well: what undoes the write is owed, and written
/// before anything else.
#[test]
fn what_undoes_a_write_beside_an_unreadable_payload_is_owed() {
    for damage in [UNDECODABLE, OUT_OF_REACH] {
        let dir = TempDir::new().expect("test: temp dir");
        let mut store = rows(dir.path(), DurabilityMode::Fsync, Some(damage));
        let mut full = None;
        refuse(&mut store, |store| {
            SNAPSHOT(store);
            full = Some(fault::refuse_appends(&[PAYLOAD_LOG]));
        })
        .expect_err("test: full");
        drop(full);
        store.store(8, &json!(8)).expect("test: room again");
        same_after_an_open(store, dir.path(), true, "owed");
    }
}

/// Without a barrier the replaced payloads may still be in the writer, and
/// the flush that would put them in the file fails: they are taken from
/// where they are.
#[test]
fn a_write_is_undone_from_payloads_the_file_does_not_hold_yet() {
    let dir = TempDir::new().expect("test: temp dir");
    let mut store = rows(dir.path(), DurabilityMode::None, None);
    let mut stop = None;
    let undone = refuse(&mut store, |store| {
        BEHIND(store);
        // Stops inside row 1: a part of it is in the file, the rest is not.
        let first = fault::fail_next_flush_after(PAYLOAD_LOG, 20);
        store.retrieve(1).expect_err("test: a flush that stops");
        drop(first);
        stop = Some(fault::fail_next_flush_after(PAYLOAD_LOG, 5));
    });
    // Whether or not the undo asked for a flush, this read does.
    let _ = store.retrieve(1);
    drop(stop);
    same_after_an_open(store, dir.path(), false, "held");
    undone.expect("nothing was damaged");
}
