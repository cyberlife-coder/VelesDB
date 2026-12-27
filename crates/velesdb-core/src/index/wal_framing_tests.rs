//! Tests for the durable append of a length-prefixed WAL and what it
//! leaves when it fails (`WalTail::append`), and for the cut of a tail an
//! open cannot read (`truncate_torn_tail`).

use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;

use super::fault::{self, At};
use super::replay::{frame_at, truncate_torn_tail};
use super::{frame, wal_write};
use crate::error::Result;
use crate::index::wal_appender::WalAppender;
#[cfg(unix)]
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};

const CTX: &str = "test WAL";

/// One whole entry: a four-byte body of `byte`.
fn entry(byte: u8) -> [u8; 8] {
    [4, 0, 0, 0, byte, byte, byte, byte]
}

fn append(appender: &WalAppender, wal: &Path, byte: u8) -> Result<u64> {
    appender
        .lock()
        .append_to(wal, CTX, |w: &mut BufWriter<std::fs::File>| {
            wal_write(w, &entry(byte), CTX)
        })
}

fn wal_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("test.wal")
}

fn bytes(wal: &Path) -> Vec<u8> {
    std::fs::read(wal).expect("test: WAL")
}

fn refusal(result: Result<u64>) -> String {
    result.expect_err("the append is refused").to_string()
}

#[test]
fn an_append_returns_where_it_began() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));

    assert_eq!(append(&appender, &wal, 1).unwrap(), 0);
    assert_eq!(append(&appender, &wal, 2).unwrap(), 8);

    assert_eq!(bytes(&wal), [entry(1), entry(2)].concat());
}

#[test]
fn an_append_whose_fsync_fails_leaves_the_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    append(&appender, &wal, 1).unwrap();

    let fsync = fault::fail_next_fsync(CTX);
    let failed = refusal(append(&appender, &wal, 2));
    drop(fsync);

    assert!(failed.contains("fsync"), "{failed}");
    assert_eq!(bytes(&wal), entry(1), "whole entries were cut back off");
    assert!(!appender.lock().is_unsettled(&wal));
    append(&appender, &wal, 3).expect("the file takes appends");
    assert_eq!(bytes(&wal), [entry(1), entry(3)].concat());
}

#[test]
fn an_append_whose_flush_tears_leaves_no_fragment() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    append(&appender, &wal, 1).unwrap();

    let flush = fault::fail_next_flush_after(CTX, 3);
    let failed = refusal(append(&appender, &wal, 2));
    drop(flush);

    assert!(failed.contains("flush"), "{failed}");
    assert_eq!(bytes(&wal), entry(1), "the fragment was cut back off");
}

/// The double fault: the append fails and so does its rollback. The bytes
/// are in the file; it refuses appends until it could be cut back, and
/// every append tries.
#[test]
fn a_file_whose_rollback_failed_refuses_appends_until_it_is_cut_back() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    append(&appender, &wal, 1).unwrap();

    let rollbacks = fault::fail_rollbacks(CTX);
    let fsync = fault::fail_next_fsync(CTX);
    refusal(append(&appender, &wal, 2));
    drop(fsync);
    assert_eq!(
        bytes(&wal),
        [entry(1), entry(2)].concat(),
        "the bytes stayed"
    );
    let refused = refusal(append(&appender, &wal, 3));
    assert!(refused.contains("refuses appends"), "{refused}");
    assert_eq!(bytes(&wal), [entry(1), entry(2)].concat(), "nothing behind");
    drop(rollbacks);

    append(&appender, &wal, 3).expect("the fault is gone: cut back, then appended");
    assert_eq!(bytes(&wal), [entry(1), entry(3)].concat());
    assert!(!appender.lock().is_unsettled(&wal));
}

/// The refusal ends when the file is emptied — behind a snapshot — or
/// replaced, whether or not it could be cut back.
#[test]
fn a_refusal_ends_when_the_file_is_emptied_or_replaced() {
    for replaced in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (appender, wal) = (WalAppender::new(), wal_in(&dir));
        append(&appender, &wal, 1).unwrap();
        let rollbacks = fault::fail_rollbacks(CTX);
        let fsync = fault::fail_next_fsync(CTX);
        refusal(append(&appender, &wal, 2));
        drop(fsync);

        std::fs::write(&wal, []).unwrap();
        if replaced {
            appender.lock().replaced(&wal);
        } else {
            appender.lock().emptied(&wal);
        }

        append(&appender, &wal, 3).expect("nothing of the failed append is left");
        assert_eq!(bytes(&wal), entry(3));
        drop(rollbacks);
    }
}

/// A rollback that shortened the file and could not fsync that is a
/// rollback that failed: nothing says durably that the bytes are gone.
#[test]
fn a_rollback_whose_fsync_fails_is_tried_again_by_the_next_append() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    append(&appender, &wal, 1).unwrap();

    let sync = fault::fail_next_truncate_sync(CTX);
    let fsync = fault::fail_next_fsync(CTX);
    refusal(append(&appender, &wal, 2));
    drop((sync, fsync));
    assert!(appender.lock().is_unsettled(&wal));

    append(&appender, &wal, 3).expect("the truncation is fsynced first");
    assert_eq!(bytes(&wal), [entry(1), entry(3)].concat());
}

/// An append that succeeded can be taken back, as one step of a change
/// that failed elsewhere.
#[test]
fn an_append_that_succeeded_can_be_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    append(&appender, &wal, 1).unwrap();
    let start = append(&appender, &wal, 2).unwrap();

    assert!(appender.lock().take_back(&wal, start, CTX));

    assert_eq!(bytes(&wal), entry(1));
}

/// The append that creates the file syncs its directory; when that fails
/// the file is removed and nothing is acknowledged.
#[cfg(unix)] // only there is a directory synced
#[test]
fn a_file_created_in_a_directory_that_cannot_be_synced_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));

    let sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    let failed = refusal(append(&appender, &wal, 1));
    drop(sync);

    assert!(failed.contains("open"), "{failed}");
    assert!(!wal.exists(), "the file is removed");
    assert!(!appender.lock().is_unsettled(&wal));
    append(&appender, &wal, 1).expect("created again, and synced");
}

/// When the file cannot be removed either, it is there with a name its
/// directory may not hold: it takes no append until the directory could
/// be synced, and every append tries.
#[cfg(unix)] // only there is a directory synced
#[test]
fn a_file_left_in_an_unsynced_directory_refuses_appends_until_it_is_synced() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));

    let sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    let removal = fault::fail_next_removal();
    refusal(append(&appender, &wal, 1));
    drop((sync, removal));
    assert!(wal.exists(), "the file stayed");
    assert!(appender.lock().is_unsettled(&wal));

    let sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    let refused = refusal(append(&appender, &wal, 1));
    drop(sync);
    assert!(refused.contains("refuses appends"), "{refused}");
    assert!(bytes(&wal).is_empty(), "nothing was written into it");

    // Emptying a file does not put its name on disk.
    appender.lock().emptied(&wal);
    assert!(appender.lock().is_unsettled(&wal));

    append(&appender, &wal, 1).expect("the directory is synced first");
    assert!(!appender.lock().is_unsettled(&wal));
    assert_eq!(bytes(&wal), entry(1));
}

/// A file made between the look that found none and the create — by an
/// opener this appender does not serialise with — is appended to, behind
/// what it holds: the create's `AlreadyExists` is not an error.
#[test]
fn an_append_takes_the_file_another_opener_made_in_between() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (WalAppender::new(), wal_in(&dir));
    let made = wal.clone();
    let in_between = fault::run_once_at(CTX, At::Creating, move || {
        std::fs::write(&made, entry(9)).unwrap();
    });

    let began = append(&appender, &wal, 1).expect("the file is there: it is opened");
    drop(in_between);

    assert_eq!(began, 8, "behind what the other opener wrote");
    assert_eq!(bytes(&wal), [entry(9), entry(1)].concat());
}

/// Two appends to one file go one after the other: the second, started
/// while the first has read the length it starts from, finds the lock
/// taken, and begins where the first ended.
#[test]
fn a_second_append_waits_for_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let (appender, wal) = (Arc::new(WalAppender::new()), wal_in(&dir));
    let (second_appender, second_wal) = (Arc::clone(&appender), wal.clone());
    let (waiting_tx, waiting_rx) = mpsc::channel();
    let (began_tx, began_rx) = mpsc::channel();

    let first = fault::run_once_at(CTX, At::LengthRead, move || {
        let second = std::thread::spawn(move || {
            let _contended = fault::on_contended(move || waiting_tx.send(()).unwrap());
            began_tx
                .send(append(&second_appender, &second_wal, 2).unwrap())
                .unwrap();
        });
        waiting_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second append found the lock taken");
        drop(second);
    });
    assert_eq!(append(&appender, &wal, 1).unwrap(), 0);
    drop(first);

    let began = began_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the second append ran");
    assert_eq!(began, 8, "behind the first, whole");
    assert_eq!(bytes(&wal), [entry(1), entry(2)].concat());
}

#[test]
fn a_frame_is_read_whole_or_not_at_all() {
    let framed = frame(&[1, 2, 3, 4]).expect("test: a frame");
    let data = [&framed[..], &[9, 0, 0, 0x80, 1]].concat();

    let whole = frame_at(&data, 0).expect("whole");
    assert_eq!((whole.body, whole.end, whole.holds), (4..8, 12, true));
    assert_eq!(frame_at(&data, 12), None, "a body shorter than declared");
    assert_eq!(frame_at(&data[..14], 12), None, "half a length prefix");
    assert_eq!(frame_at(&data[..12], 12), None, "the end");
    assert_eq!(frame_at(&entry(1), 0), None, "no CRC");
}

fn kept_beside(wal: &Path) -> Vec<PathBuf> {
    let mut kept: Vec<_> = std::fs::read_dir(wal.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(".unreadable-"))
        .collect();
    kept.sort();
    kept
}

/// The tail an open cannot read is cut, and kept first: when the bytes
/// are written beside the WAL, the WAL still holds them.
#[test]
fn an_unreadable_tail_is_kept_before_it_is_cut() {
    let dir = tempfile::tempdir().unwrap();
    let wal = wal_in(&dir);
    let data = [entry(1).as_slice(), &[9, 0, 0, 0, 1]].concat();
    std::fs::write(&wal, &data).unwrap();
    let (whole, watched) = (data.len() as u64, wal.clone());
    let written = crate::storage::quarantine::hooks::on_written(move || {
        assert_eq!(std::fs::metadata(&watched).unwrap().len(), whole);
    });

    truncate_torn_tail(&wal, 8, &data, CTX).unwrap();
    drop(written);

    assert_eq!(bytes(&wal), entry(1));
    let kept = kept_beside(&wal);
    assert_eq!(kept.len(), 1);
    assert_eq!(std::fs::read(&kept[0]).unwrap(), [9, 0, 0, 0, 1]);
}

#[test]
fn a_file_read_to_its_end_is_not_touched() {
    let dir = tempfile::tempdir().unwrap();
    let wal = wal_in(&dir);
    std::fs::write(&wal, entry(1)).unwrap();

    truncate_torn_tail(&wal, 8, &entry(1), CTX).unwrap();

    assert_eq!(bytes(&wal), entry(1));
    assert!(kept_beside(&wal).is_empty());
}

/// Bytes that could not be kept durably are not cut; a cut that fails
/// fails the open with the bytes kept and still in the file.
#[cfg(unix)] // only there is a directory synced
#[test]
fn a_tail_that_cannot_be_kept_or_cut_fails_the_open_and_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let wal = wal_in(&dir);
    let data = [entry(1).as_slice(), &[9, 0, 0, 0, 1]].concat();
    std::fs::write(&wal, &data).unwrap();

    let sync = FaultGuard::inject(AtomicWriteBoundary::ParentDirectorySync);
    let not_kept = truncate_torn_tail(&wal, 8, &data, CTX).expect_err("not kept durably");
    drop(sync);
    assert!(
        not_kept.to_string().contains("nothing was cut"),
        "{not_kept}"
    );
    assert_eq!(bytes(&wal), data);

    let cut = fault::fail_next_cut(CTX);
    let not_cut = truncate_torn_tail(&wal, 8, &data, CTX).expect_err("not cut");
    drop(cut);
    assert!(not_cut.to_string().contains("could not be"), "{not_cut}");
    assert_eq!(bytes(&wal), data, "the tail is still in the file");
    assert!(!kept_beside(&wal).is_empty(), "and kept beside it");
}
