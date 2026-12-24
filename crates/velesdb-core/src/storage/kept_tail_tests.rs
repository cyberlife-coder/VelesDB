//! What the open of the vector or the payload log takes out of the file
//! because its replay could not read it is kept beside the log first, byte
//! for byte.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::quarantine::hooks;
use super::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};

/// The bytes of every quarantined part of `log`, by name.
fn kept(log: &Path) -> Vec<Vec<u8>> {
    let prefix = format!("{}.unreadable-", log.file_name().unwrap().display());
    let entries = std::fs::read_dir(log.parent().unwrap()).unwrap();
    let mut names: Vec<PathBuf> = entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(&prefix)
        })
        .collect();
    names.sort();
    names
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect()
}

/// Runs `open`, and checks that the log was still whole when the bytes the
/// open keeps were on the disk.
fn assert_kept_before_cut(log: &Path, open: impl FnOnce()) {
    let (whole, path) = (std::fs::read(log).unwrap(), log.to_path_buf());
    let _written = hooks::on_written(move || {
        assert!(std::fs::read(&path).unwrap() == whole, "cut before kept");
    });
    open();
}

/// A payload log with a torn tail, or bytes no build wrote with records
/// behind them, which its replay does not reach either.
#[test]
fn a_payload_logs_unreadable_tail_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("payloads.log");
    let mut store = LogPayloadStorage::new(dir.path()).unwrap();
    store.store(1, &json!({"n": 1})).unwrap();
    let readable = std::fs::read(&log).unwrap();
    store.store(2, &json!({"n": 2})).unwrap();
    drop(store);
    let mut bytes = std::fs::read(&log).unwrap();
    bytes[readable.len()] = 0x7F;
    std::fs::write(&log, &bytes).unwrap();

    assert_kept_before_cut(&log, || {
        let store = LogPayloadStorage::new(dir.path()).unwrap();
        assert_eq!(store.ids(), [1]);
    });
    assert_eq!(std::fs::read(&log).unwrap(), readable);
    assert_eq!(kept(&log), [&bytes[readable.len()..]]);

    drop(LogPayloadStorage::new(dir.path()).unwrap());
    assert_eq!(kept(&log).len(), 1, "a whole log keeps nothing");
}

/// The log of a vector store that stopped after three stores, unflushed, and
/// the length of a store frame.
fn three_frames(dir: &Path) -> (PathBuf, Vec<u8>, usize) {
    let mut store = MmapStorage::new(dir, 2).unwrap();
    for id in 1..=3 {
        store.store(id, &[1.0, 2.0]).unwrap();
    }
    drop(store);
    let log = dir.join("vectors.wal");
    let bytes = std::fs::read(&log).unwrap();
    let frame = bytes.len() / 3;
    assert_eq!(frame * 3, bytes.len(), "premise: three frames");
    (log, bytes, frame)
}

/// A vector log whose replay skips a record that fails its CRC and stops at
/// a torn one is emptied once what it read is durable: what it did not read
/// is kept.
#[test]
fn what_a_vector_logs_replay_skips_and_stops_at_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (log, mut bytes, frame) = three_frames(dir.path());
    bytes[2 * frame - 1] ^= 0xFF;
    bytes.truncate(3 * frame - 2);
    std::fs::write(&log, &bytes).unwrap();

    assert_kept_before_cut(&log, || {
        let store = MmapStorage::new(dir.path(), 2).unwrap();
        assert_eq!(store.ids(), [1]);
    });
    assert!(std::fs::read(&log).unwrap().is_empty());
    assert_eq!(kept(&log), [&bytes[frame..]]);
}

/// A vector log in which no record is readable is emptied, and kept whole.
#[test]
fn a_vector_log_nothing_is_read_of_is_kept_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (log, mut bytes, frame) = three_frames(dir.path());
    bytes.truncate(frame - 1);
    std::fs::write(&log, &bytes).unwrap();

    assert_kept_before_cut(&log, || {
        drop(MmapStorage::new(dir.path(), 2).unwrap());
    });
    assert!(std::fs::read(&log).unwrap().is_empty());
    assert_eq!(kept(&log), [bytes]);
}

/// A vector log replayed whole keeps nothing.
#[test]
fn a_vector_log_read_whole_keeps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (log, _, _) = three_frames(dir.path());
    let store = MmapStorage::new(dir.path(), 2).unwrap();
    assert_eq!(store.len(), 3);
    assert!(kept(&log).is_empty());
}
