//! What a power cut leaves of a log, for the tests of every log: the
//! index WALs (`index::wal_framing`) and the stores' (`append_log`).
//!
//! A sync that succeeds puts on the disk what was written since the last
//! one. A sync that fails does not, and what it had to write never gets
//! there: the system marks those pages clean, so the next sync answers `Ok`
//! without them. Written again, they are written like any other. That is the
//! model of the fsync behaviour of Linux, and of what a log must survive.
//!
//! [`watch`] records, on this thread, the syncs and cuts of the logs of one
//! directory; the copy of it [`PowerCut::now`] returns holds each log as a
//! power cut at that moment leaves it, and every other file as it is.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

/// A log's file as the disk has it.
#[derive(Default)]
struct Disk {
    durable: Vec<u8>,
    /// How long the file was when it was last synced, or a sync failed: what
    /// is behind was written since.
    seen: u64,
    /// What was written in place since.
    again: Vec<Range<u64>>,
    /// Whether a part of it was synced through a mapping
    /// ([`mapped_synced`]): it is no log, and shown as one.
    mapped: bool,
}

thread_local! {
    static DISKS: RefCell<Option<HashMap<u64, Disk>>> = const { RefCell::new(None) };
}

/// The recording, for as long as it lives.
pub(crate) struct PowerCut(PathBuf);

/// Records what this thread puts on the disk of the logs in `dir`, whose
/// files count as synced now.
pub(crate) fn watch(dir: &Path) -> PowerCut {
    let mut disks = HashMap::new();
    for (path, inode) in files(dir) {
        let durable = did(std::fs::read(path));
        let disk = Disk {
            seen: durable.len() as u64,
            durable,
            ..Disk::default()
        };
        disks.insert(inode, disk);
    }
    DISKS.with(|watched| *watched.borrow_mut() = Some(disks));
    PowerCut(dir.to_path_buf())
}

/// What a step of the recording gave: one that fails fails the test.
#[track_caller]
fn did<T, E: std::fmt::Debug>(step: std::result::Result<T, E>) -> T {
    step.unwrap_or_else(|error| panic!("test: the power-cut recording: {error:?}"))
}

/// The files of `dir`, with their inodes.
fn files(dir: &Path) -> Vec<(PathBuf, u64)> {
    let entries = did(std::fs::read_dir(dir));
    let entry = |entry: std::io::Result<std::fs::DirEntry>| {
        let entry = did(entry);
        let metadata = did(entry.metadata());
        (metadata.is_file()).then(|| (entry.path(), metadata.ino()))
    };
    entries.filter_map(entry).collect()
}

impl Drop for PowerCut {
    fn drop(&mut self) {
        DISKS.with(|disks| *disks.borrow_mut() = None);
    }
}

impl PowerCut {
    /// The directory as a power cut leaves it now.
    pub(crate) fn now(&self) -> tempfile::TempDir {
        let copy = did(tempfile::tempdir());
        for (path, inode) in files(&self.0) {
            let to = copy.path().join(did(path.file_name().ok_or("no name")));
            let log = path.extension().is_some_and(|e| e == "wal" || e == "log");
            let bytes = match on_disk(inode, log) {
                Some(durable) => durable,
                None => did(std::fs::read(path)),
            };
            did(std::fs::write(to, bytes));
        }
        copy
    }
}

/// What the disk has of the file with this inode, if it is known and it is a
/// `log` or a mapped file a sync was recorded of.
fn on_disk(inode: u64, log: bool) -> Option<Vec<u8>> {
    DISKS.with(|disks| {
        let disks = disks.borrow();
        let disk = disks.as_ref()?.get(&inode)?;
        (log || disk.mapped).then(|| disk.durable.clone())
    })
}

/// Runs `event` on what the disk has of `file`, when a test watches.
fn record(file: &File, event: impl FnOnce(&mut Disk, u64)) {
    DISKS.with(|disks| {
        if let Some(disks) = disks.borrow_mut().as_mut() {
            let metadata = did(file.metadata());
            event(disks.entry(metadata.ino()).or_default(), metadata.len());
        }
    });
}

/// A sync of `file`, open for reading, answered `Ok`, or not.
pub(crate) fn synced(file: &File, ok: bool) {
    record(file, |disk, len| {
        let mut written = std::mem::take(&mut disk.again);
        written.push(disk.seen.min(len)..len);
        disk.seen = len;
        if !ok {
            return;
        }
        disk.durable.resize(did(usize::try_from(len)), 0);
        for range in written {
            let small = |at| did(usize::try_from(at));
            let bytes = small(range.start)..small(range.end.min(len));
            did(file.read_exact_at(&mut disk.durable[bytes], range.start));
        }
    });
}

/// [`synced`] of the log at `path`, whose handle may not read.
pub(crate) fn synced_at(path: &Path, ok: bool) {
    synced(&did(File::open(path)), ok);
}

/// `file` was cut to `len` bytes.
pub(crate) fn cut(file: &File, len: u64) {
    record(file, |disk, _| {
        disk.seen = disk.seen.min(len);
        disk.again.retain(|range| range.start < len);
    });
}

/// `range` of `file` was written again, in place.
pub(crate) fn wrote_again(file: &File, range: Range<u64>) {
    record(file, |disk, _| disk.again.push(range));
}

/// `range` of `file`, written through a mapping, reached the disk: by a sync,
/// or because the system wrote it, which it may at any moment.
pub(crate) fn mapped_synced(file: &File, range: Range<u64>) {
    record(file, |disk, _| disk.mapped = true);
    wrote_again(file, range);
    synced(file, true);
}
