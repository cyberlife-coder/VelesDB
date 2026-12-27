//! What an [`AppendLog`] holds after a failure, on the bytes of its file.
//! The faults are injected ones (`index::wal_framing::fault`) and one real:
//! a flush that wrote part of what the writer held.

use std::path::PathBuf;

use tempfile::TempDir;

use super::super::log_payload_io::read_accepted_payload;
use super::*;

const LOG: &str = "test WAL";

fn log() -> (TempDir, PathBuf, AppendLog) {
    let dir = TempDir::new().expect("test: temp dir");
    let path = dir.path().join("log");
    let log = AppendLog::open(&path, LOG).expect("test: open");
    (dir, path, log)
}

fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("test: read")
}

/// A flush that stops after `written` bytes keeps the rest for the next.
fn stop_flush_after(log: &mut AppendLog, written: usize) {
    let _fault = fault::fail_next_flush_after(LOG, written);
    log.barrier(Barrier::Flushed).expect_err("test: stopped");
}

#[test]
fn an_append_says_where_it_starts_and_moves_the_end() {
    let (_dir, path, mut log) = log();
    assert_eq!(log.append(b"one", Barrier::Held).expect("test"), 0);
    assert_eq!(log.append(b"two!", Barrier::Synced).expect("test"), 3);
    assert_eq!(log.end(), 7);
    assert_eq!(bytes(&path), b"onetwo!");
    drop(log);
    let reopened = AppendLog::open(&path, LOG).expect("test: reopen");
    assert_eq!(reopened.end(), 7, "an open appends behind what is there");
}

#[test]
fn a_refused_append_leaves_the_records_before_it_and_nothing_else() {
    let faults: [fn() -> crate::hook_guard::Armed; 4] = [
        || fault::fail_next_write(LOG),
        || fault::fail_next_flush_after(LOG, 5),
        || fault::fail_next_flush_after(LOG, 0),
        || fault::fail_next_fsync(LOG),
    ];
    for (step, fault) in faults.iter().enumerate() {
        let (_dir, path, mut log) = log();
        log.append(b"held", Barrier::Held).expect("test");
        let armed = fault();
        log.append(b"refused", Barrier::Synced)
            .expect_err("test: refused");
        drop(armed);
        assert_eq!(log.end(), 4, "fault {step}");
        log.append(b"later", Barrier::Synced).expect("test");
        assert_eq!(bytes(&path), b"heldlater", "fault {step}");
    }
}

/// The records before the refused batch are partly in the file and partly
/// in the writer: none of either is dropped with it.
#[test]
fn a_refused_append_behind_a_stopped_flush_drops_only_itself() {
    let (_dir, path, mut log) = log();
    log.append(b"abcdefghij", Barrier::Held).expect("test");
    stop_flush_after(&mut log, 3);
    assert_eq!(bytes(&path), b"abc");
    stop_flush_after(&mut log, 2);
    let armed = fault::fail_next_flush_after(LOG, 1);
    log.append(b"refused", Barrier::Flushed)
        .expect_err("test: refused");
    drop(armed);
    log.append(b"!", Barrier::Flushed).expect("test");
    assert_eq!(bytes(&path), b"abcdefghij!");
}

#[test]
fn a_log_that_cannot_be_cut_takes_nothing_until_it_can() {
    let (_dir, path, mut log) = log();
    log.append(b"kept", Barrier::Synced).expect("test");
    let uncut = fault::fail_rollbacks(LOG);
    let armed = fault::fail_next_write(LOG);
    log.append(b"refused!", Barrier::Synced)
        .expect_err("test: refused");
    drop(armed);
    assert_eq!(bytes(&path), b"keptrefu", "the premise: a fragment");

    let refused = log.append(b"later", Barrier::Held).expect_err("refuses");
    assert!(refused.to_string().contains("refuses writes"), "{refused}");
    log.barrier(Barrier::Synced).expect_err("nor is it synced");
    log.expose().expect("what it accepted is in the file");
    drop(uncut);
    log.append(b"later", Barrier::Synced).expect("test");
    assert_eq!(bytes(&path), b"keptlater");
}

/// A cut that shortened the file and could not be synced is not durable:
/// the next append syncs it first.
#[test]
fn a_cut_that_was_not_synced_is_synced_before_the_next_append() {
    let (_dir, path, mut log) = log();
    log.append(b"kept", Barrier::Synced).expect("test");
    let sync = fault::fail_next_truncate_sync(LOG);
    let armed = fault::fail_next_write(LOG);
    log.append(b"refused!", Barrier::Synced)
        .expect_err("test: refused");
    drop((sync, armed));
    assert_eq!(bytes(&path), b"kept", "cut");
    let sync = fault::fail_next_truncate_sync(LOG);
    log.append(b"later", Barrier::Held).expect_err("not synced");
    drop(sync);
    log.append(b"later", Barrier::Flushed).expect("test");
    assert_eq!(bytes(&path), b"keptlater");
}

/// Emptying the log drops what its writer holds: left there, it would land
/// at the start of the emptied file.
#[test]
fn a_cut_drops_what_the_writer_holds_behind_it() {
    let (_dir, path, mut log) = log();
    log.append(b"abcdef", Barrier::Synced).expect("test");
    log.append(b"held", Barrier::Held).expect("test");
    log.cut_to(0).expect("test: emptied");
    assert_eq!((log.end(), bytes(&path).len()), (0, 0));
    log.append(b"new", Barrier::Synced).expect("test");
    assert_eq!(bytes(&path), b"new");
}

/// A cut only shortens: the next record starts where the last one ended.
#[test]
fn a_cut_past_the_end_moves_nothing() {
    let (_dir, path, mut log) = log();
    log.append(b"abc", Barrier::Synced).expect("test");
    log.cut_to(9).expect("test: nothing to cut");
    assert_eq!(log.append(b"def", Barrier::Synced).expect("test"), 3);
    assert_eq!(bytes(&path), b"abcdef");
}

/// The cut follows the open file, not its path.
#[test]
fn a_cut_follows_the_open_file_after_its_path_is_replaced() {
    let (dir, path, mut log) = log();
    log.append(b"good", Barrier::Synced).expect("test");
    let moved = dir.path().join("moved");
    std::fs::rename(&path, &moved).expect("test: move the open file");
    std::fs::write(&path, b"replacement").expect("test: replace the path");
    let armed = fault::fail_next_write(LOG);
    log.append(b"torn", Barrier::Synced)
        .expect_err("test: refused");
    drop(armed);
    log.append(b"next", Barrier::Synced).expect("test");
    assert_eq!(bytes(&moved), b"goodnext");
    assert_eq!(bytes(&path), b"replacement");
}

/// The directory was given to another store since: what the log holds, owes
/// or has to cut is not written into the file, by a read or by its drop.
#[test]
fn a_log_whose_directory_was_given_away_writes_nothing() {
    let leaves: [fn(&mut AppendLog); 3] = [
        |log| {
            log.append(b"held", Barrier::Held).expect("test: held");
        },
        |log| {
            let _faults = (fault::fail_rollbacks(LOG), fault::fail_next_fsync(LOG));
            log.append(b"uncut", Barrier::Synced)
                .expect_err("test: refused");
        },
        |log| {
            let _fault = fault::fail_next_write(LOG);
            log.append_or_owe(b"owed", Barrier::Synced)
                .expect_err("test: refused");
        },
    ];
    for (n, leave) in leaves.iter().enumerate() {
        let (dir, path, mut log) = log();
        log.append(b"old", Barrier::Synced).expect("test");
        leave(&mut log);
        crate::index::wal_appender::forget_dir(dir.path());
        let mut new = AppendLog::open(&path, LOG).expect("test: open");
        new.append(b"new", Barrier::Synced).expect("test");
        let before = bytes(&path);

        assert_eq!(
            log.expose().is_err(),
            n == 0,
            "{n}: what it holds is not there"
        );
        drop(log);

        assert_eq!(bytes(&path), before, "{n}");
        assert_eq!(
            new.readers().accepted(),
            before.len() as u64,
            "{n}: open still"
        );
    }
}

/// Closed while its directory is its own, a log writes what it holds.
#[test]
fn a_log_closed_writes_what_it_holds() {
    let (_dir, path, mut log) = log();
    log.append(b"held", Barrier::Held).expect("test: held");
    let readers = log.readers();
    drop(log);
    assert_eq!(bytes(&path), b"held");
    assert_eq!(readers.accepted(), u64::MAX, "no store has it open");
}

/// A log that cannot be settled when it is closed keeps what it accepted, and
/// nothing of what it refused.
#[test]
fn a_log_closed_unsettled_writes_what_it_accepted() {
    let (_dir, path, mut log) = log();
    log.append(b"held", Barrier::Held).expect("test: held");
    {
        let _faults = (
            fault::fail_next_flush_after(LOG, 2),
            fault::fail_next_truncate_sync(LOG),
        );
        log.append(b"refused", Barrier::Flushed)
            .expect_err("test: refused");
    }
    let _fault = fault::fail_next_truncate_sync(LOG);
    drop(log);
    assert_eq!(bytes(&path), b"held");
}

/// A damaged length is refused for what it is, before a buffer of that size
/// is asked for: the length a payload may have ends where the log does, the
/// records still in the writer included.
#[test]
fn a_payload_longer_than_the_log_is_refused_by_its_length() {
    let (_dir, _path, mut log) = log();
    log.append(&3u32.to_le_bytes(), Barrier::Synced)
        .expect("test");
    log.append(b"abc", Barrier::Held).expect("test");
    let stored = read_accepted_payload(&log, 0).expect("the last payload of the log");
    assert_eq!(stored.payload(), b"abc");

    for declared in [1, u32::MAX] {
        let (_dir, _path, mut log) = self::log();
        log.append(&declared.to_le_bytes(), Barrier::Held)
            .expect("test");
        let refused = read_accepted_payload(&log, 0).err().expect("nothing there");
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData, "{declared}");
    }
}
