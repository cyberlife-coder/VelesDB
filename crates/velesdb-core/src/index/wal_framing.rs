//! Shared length-prefixed WAL framing helpers.
//!
//! The BM25 index WAL ([`crate::index::bm25_persistence_wal`]) and the
//! graph edge WAL ([`crate::collection::graph::edge_wal`]) use the same
//! on-disk discipline: append-mode `BufWriter`, fsync per flush, and a
//! `[u32 body_len]`-prefixed entry framing so unknown / truncated entries
//! are skippable during replay. Those file-open / write / flush / header
//! helpers live here so the two WALs do not duplicate them.
//!
//! The sparse index WAL (`index/sparse/persistence_wal.rs`) frames its
//! entries the same way behind its own header, and shares the two helpers
//! every such WAL needs whatever it holds: the durable append that leaves
//! the file as it was when it fails ([`WalTail::append`], reached only
//! through the WAL's append lock, `wal_appender`) and the cut of a torn
//! tail ([`truncate_torn_tail`]).
//!
//! Every frame of those WALs is made here ([`frame`]) and read here
//! ([`replay_frames`]): its length prefix, with [`CRC_FRAME`] set, its body,
//! and the CRC32 of both — the vector WAL's design. A frame that is cut, or
//! whose bytes a crash zeroed from some offset on, fails its CRC and is
//! never read as another entry; a frame without the bit is one an earlier
//! version wrote, and is read by the rule it was written under
//! (`STORAGE_FORMAT`, "Torn tail vs mid-stream corruption").
//!
//! The `context` argument is woven into error messages so each caller's
//! diagnostics stay distinguishable (e.g. "BM25 WAL open" vs
//! "Edge WAL open").

use std::io::{BufWriter, Write};
use std::path::Path;

use super::wal_appender::WalTail;
use crate::error::{Error, Result};
use crate::storage::atomic_write::sync_parent_directory;
use crate::storage::quarantine::keep_bytes_beside;
use crate::storage::snapshot::crc32_hash;

/// The bit of a frame's length prefix that says the frame carries a CRC:
/// `[u32 body_len | CRC_FRAME][body][u32 crc32]`, the CRC over the prefix
/// and the body. Every frame is written with it ([`frame`]); a frame
/// without it is one an earlier version wrote — its body length, its body,
/// and no CRC.
pub(crate) const CRC_FRAME: u32 = 1 << 31;

/// `body` as a frame of a length-framed WAL: its length prefix, with
/// [`CRC_FRAME`] set, the body, then the CRC32 of the two.
///
/// # Errors
///
/// Why `body` cannot be framed: it is `2^31` bytes long or more, which no
/// length prefix holds beside the bit.
pub(crate) fn frame(body: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let prefix = flagged_len(body.len())?;
    let mut framed = Vec::with_capacity(body.len() + 8);
    framed.extend_from_slice(&prefix.to_le_bytes());
    framed.extend_from_slice(body);
    let crc = crc32_hash(&framed);
    framed.extend_from_slice(&crc.to_le_bytes());
    Ok(framed)
}

/// The length prefix of a frame of a `len`-byte body: `len` with
/// [`CRC_FRAME`] set, or why no prefix holds it.
fn flagged_len(len: usize) -> std::result::Result<u32, String> {
    u32::try_from(len)
        .ok()
        .filter(|len| len & CRC_FRAME == 0)
        .map(|len| len | CRC_FRAME)
        .ok_or_else(|| format!("an entry of {len} bytes, more than a frame holds"))
}

/// A WAL file that could not be opened for append.
struct NotOpened {
    error: std::io::Error,
    /// The file was created, its directory could not be synced, and the
    /// file could not be removed again: it is there, and its directory may
    /// not hold its name on disk.
    left_unsynced: bool,
}

impl From<std::io::Error> for NotOpened {
    fn from(error: std::io::Error) -> Self {
        Self {
            error,
            left_unsynced: false,
        }
    }
}

/// Opens the WAL at `wal_path` for append, creating it when it is not
/// there ([`WalTail::open_for_append`]).
fn open_or_create(wal_path: &Path, context: &str) -> std::result::Result<std::fs::File, NotOpened> {
    let open = || std::fs::OpenOptions::new().append(true).open(wal_path);
    match open() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        opened => return Ok(opened?),
    }
    #[cfg(test)]
    fault::reached(context, fault::At::Creating);
    #[cfg(not(test))]
    let _ = context;
    match create_for_append(wal_path) {
        // Made in between by an opener this one is not serialised with:
        // the appends of one file share its appender, which every writer
        // of a collection holds here, so only a caller outside one can
        // meet this. Whoever made it syncs its directory.
        Err(NotOpened { error, .. }) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(open()?)
        }
        created => created,
    }
}

/// Creates the WAL at `wal_path` and syncs its directory. When the sync
/// fails the empty file is removed; a removal that fails too is logged as
/// an error and reported ([`NotOpened::left_unsynced`]).
fn create_for_append(wal_path: &Path) -> std::result::Result<std::fs::File, NotOpened> {
    let created = std::fs::OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(wal_path)?;
    let Err(error) = sync_parent_directory(wal_path) else {
        return Ok(created);
    };
    drop(created);
    #[cfg(test)]
    let removed = fault::removal().and_then(|()| std::fs::remove_file(wal_path));
    #[cfg(not(test))]
    let removed = std::fs::remove_file(wal_path);
    if let Err(removal) = &removed {
        tracing::error!(
            wal = %wal_path.display(),
            error = %removal,
            "a WAL file created in a directory that could not be synced could not be removed: \
             it takes no append until its directory could be synced"
        );
    }
    Err(NotOpened {
        error,
        left_unsynced: removed.is_err(),
    })
}

/// Writes `bytes` to the WAL writer.
///
/// # Errors
///
/// Returns [`Error::Index`] if the write fails.
pub(crate) fn wal_write(
    w: &mut BufWriter<std::fs::File>,
    bytes: &[u8],
    context: &str,
) -> Result<()> {
    w.write_all(bytes)
        .map_err(|e| Error::Index(format!("{context} write: {e}")))
}

impl WalTail<'_> {
    /// Opens the WAL at `wal_path` for append, creating it when it is not
    /// there.
    ///
    /// The append that creates the file is acknowledged like any other,
    /// once its entries are fsynced — and an fsynced file whose name its
    /// directory does not hold on disk yet is lost by a power cut, entries
    /// and all. So the directory is synced before a file created here is
    /// handed out. When that sync fails the empty file is removed and the
    /// open fails: the next append creates it again, and syncs. When the
    /// removal fails too the file is there, and the appender remembers
    /// that its directory was not synced: the next append to it syncs the
    /// directory before anything else, and is refused while that fails
    /// ([`Self::restore`]).
    ///
    /// # Errors
    ///
    /// Returns the I/O error of the open, the creation or the directory
    /// sync.
    pub(crate) fn open_for_append(
        &mut self,
        wal_path: &Path,
        context: &str,
    ) -> std::io::Result<std::fs::File> {
        open_or_create(wal_path, context).map_err(|not_opened| {
            if not_opened.left_unsynced {
                self.directory_not_synced(wal_path);
            }
            not_opened.error
        })
    }

    /// [`Self::append`] to the WAL at `wal_path`, opened for it
    /// ([`Self::open_for_append`]) and wrapped in a `BufWriter`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CollectionDropped`], with no file opened or
    /// created, once the appender's collection was dropped
    /// ([`Self::alive`]); [`Error::Index`] if the file cannot be opened, or
    /// was created and its directory could not be synced; and the errors of
    /// [`Self::append`].
    pub(crate) fn append_to(
        &mut self,
        wal_path: &Path,
        context: &str,
        write: impl FnOnce(&mut BufWriter<std::fs::File>) -> Result<()>,
    ) -> Result<u64> {
        // Before the file is opened, or created: a dropped collection's
        // directory gets no file from it.
        let _alive = self.alive()?;
        let file = self
            .open_for_append(wal_path, context)
            .map_err(|e| Error::Index(format!("{context} open: {e}")))?;
        #[cfg(test)]
        io_counters::record_open(wal_path, context);
        self.append(BufWriter::new(file), wal_path, context, write)
    }

    /// Records that the name of the WAL at `wal_path` may not be in its
    /// directory on disk: the file was created, or put in place of
    /// another, and the directory sync behind that failed. The next append
    /// to it syncs the directory first ([`Self::restore`]).
    pub(crate) fn directory_not_synced(&mut self, wal_path: &Path) {
        let key = self.tail.key(wal_path);
        self.tail
            .unsettled
            .entry(key)
            .or_default()
            .directory_unsynced = true;
    }

    /// Appends to the WAL at `wal_path` what `write` buffers into `w`, its
    /// append-mode writer, behind one flush and one fsync, and returns the
    /// length the file had before: where the append begins. When any of it
    /// fails — a frame that cannot be encoded, the write, the flush, the
    /// fsync — the file is truncated back to that length, and the
    /// truncation is fsynced, before the error is returned
    /// ([`Self::take_back`]).
    ///
    /// An append that fails must leave nothing behind, because its caller
    /// applies nothing and reports the error:
    ///
    /// - a fragment — part of the buffer written before the failure — would
    ///   be followed by the next acknowledged entries, and the next open,
    ///   which stops at the first entry it cannot read whole and cuts the
    ///   file there ([`truncate_torn_tail`]), would discard them with it;
    /// - whole entries whose fsync failed would be replayed by the next
    ///   open: a change the caller was told had failed, applied after a
    ///   restart.
    ///
    /// The length read here is the length the append started from because
    /// this is a method of the WAL's append lock, held: no other append to
    /// the file runs between the read and the end of the rollback. A
    /// rollback that cut at a length another append had moved would take
    /// that append's acknowledged entry with it. Frames of two appends
    /// cannot interleave either, which an append larger than the writer's
    /// buffer, flushed in several writes, would otherwise allow.
    ///
    /// # When the rollback fails too
    ///
    /// The bytes may still be in the file, and the appender remembers the
    /// length the acknowledged entries end at. The file then refuses
    /// appends for exactly as long as it may hold those bytes: an entry
    /// written behind them would be acknowledged, and the next open —
    /// which cuts the file at the first entry it cannot read whole — would
    /// cut it off with them. Every append starts by trying the truncation
    /// again ([`Self::restore`]) and goes on when it works, so the refusal
    /// ends with the fault that caused it, whether or not anything flushes
    /// the file in between. It also ends when the file is emptied or
    /// replaced ([`Self::emptied`]).
    ///
    /// Until one of those happens the bytes are in the file, and a process
    /// that stops there leaves them to the next open's replay: a fragment
    /// is cut and quarantined, whole entries whose fsync failed are
    /// replayed.
    ///
    /// # A file its directory may not hold
    ///
    /// The same refusal covers a file whose name may not be in its
    /// directory on disk ([`Self::directory_not_synced`]): an entry
    /// fsynced into it would be lost with the file. Every append starts by
    /// syncing the directory again, and goes on when that works.
    ///
    /// # Errors
    ///
    /// Returns the error of `write`, or [`Error::Index`] if the length
    /// cannot be read, the flush or fsync fails, the file still holds
    /// what a failed append left and it could not be removed, or its
    /// directory still cannot be synced.
    pub(crate) fn append(
        &mut self,
        mut w: BufWriter<std::fs::File>,
        wal_path: &Path,
        context: &str,
        write: impl FnOnce(&mut BufWriter<std::fs::File>) -> Result<()>,
    ) -> Result<u64> {
        let _alive = self.alive()?;
        self.restore(wal_path, context)?;
        let start = w
            .get_ref()
            .metadata()
            .map_err(|e| Error::Index(format!("{context} length: {e}")))?
            .len();
        #[cfg(test)]
        fault::reached(context, fault::At::LengthRead);
        let behind = write(&mut w).and_then(|()| flush_wal(&mut w, wal_path, context));
        if let Err(error) = behind {
            #[cfg(test)]
            fault::reached(context, fault::At::Rollback);
            // Taken apart, not dropped: a drop would write what the writer
            // still buffers.
            let (file, _unwritten) = w.into_parts();
            drop(file);
            self.take_back(wal_path, start, context);
            return Err(error);
        }
        Ok(start)
    }

    /// Settles the WAL at `wal_path`: brings it back to the length its
    /// acknowledged entries end at, when a rollback that failed may have
    /// left bytes behind them, and syncs its directory, when its name may
    /// not be in it on disk. A file with no such history is not touched.
    ///
    /// Run by every append before it reads the file's length, and by an
    /// owner before anything else it does to the file that reads its
    /// length or its header.
    ///
    /// A file whose collection was dropped refuses every append
    /// ([`Self::alive`]).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Index`] — the file refuses appends — while the
    /// truncation, its fsync or the directory sync still fails;
    /// [`Error::CollectionDropped`] once its collection was dropped.
    pub(crate) fn restore(&mut self, wal_path: &Path, context: &str) -> Result<()> {
        let _alive = self.alive()?;
        let key = self.tail.key(wal_path);
        let Some(unsettled) = self.tail.unsettled.get_mut(&key) else {
            return Ok(());
        };
        if let Some(acknowledged) = unsettled.cut_to {
            roll_back(wal_path, acknowledged, context).map_err(|error| {
                Error::Index(format!(
                    "{context} refuses appends: a failed append left bytes in the file that \
                     cannot be removed ({error}); every append tries again, and the file accepts \
                     them once it could be cut back, or was emptied by a flush"
                ))
            })?;
            unsettled.cut_to = None;
        }
        if unsettled.directory_unsynced {
            sync_parent_directory(wal_path).map_err(|error| {
                Error::Index(format!(
                    "{context} refuses appends: its directory could not be synced since the \
                     file was put in it ({error}); every append tries again, and the file \
                     accepts them once the directory could be synced"
                ))
            })?;
        }
        self.tail.unsettled.remove(&key);
        Ok(())
    }

    /// Takes back off the WAL at `wal_path` everything from `start` on, and
    /// says whether the file is back at `start`, durably: the bytes of an
    /// append that failed, or an append that succeeded — whole, fsynced —
    /// as one step of a change that then failed at another file.
    ///
    /// `start` is where that append began, read under this lock when it was
    /// made. If the lock was released in between, that nothing else was
    /// appended to the file since is the caller's to arrange, with a lock
    /// of its own held from that append to here.
    ///
    /// The one rule for a truncation that fails, whichever of the two it
    /// was for: it is logged as an error and the file is remembered with
    /// `start`, so that it refuses appends until it is back there
    /// ([`Self::append`]). A truncation that succeeds leaves nothing to
    /// cut: the file ends where its acknowledged entries do.
    pub(crate) fn take_back(&mut self, wal_path: &Path, start: u64, context: &str) -> bool {
        if roll_back(wal_path, start, context).is_ok() {
            self.emptied(wal_path);
            return true;
        }
        tracing::error!(
            "{context} refuses appends until it could be cut back to {start} bytes, or is \
             emptied: an append that was not acknowledged may have left bytes in it"
        );
        let key = self.tail.key(wal_path);
        let unsettled = self.tail.unsettled.entry(key).or_default();
        unsettled.cut_to = Some(unsettled.cut_to.map_or(start, |known| known.min(start)));
        false
    }

    /// The length the acknowledged entries of the WAL at `wal_path` end at:
    /// its length, or less when a failed append may have left bytes behind
    /// them that could not be cut ([`Self::take_back`]). A missing file
    /// holds none. Read under this lock, nothing is appended to the file
    /// until it is released: what a snapshot taken now holds is exactly the
    /// entries before this length ([`Self::keep_after`]).
    ///
    /// A file whose collection was dropped is not read: what a flush would
    /// take from it is the new collection's ([`Self::alive`]).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Index`] if the file's length cannot be read;
    /// [`Error::CollectionDropped`] if its collection was dropped.
    pub(crate) fn acknowledged_len(&self, wal_path: &Path, context: &str) -> Result<u64> {
        let _alive = self.alive()?;
        let len = match std::fs::metadata(wal_path) {
            Ok(metadata) => metadata.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(Error::Index(format!("{context} length: {e}"))),
        };
        let cut_to = self
            .tail
            .unsettled
            .get(&self.tail.key(wal_path))
            .and_then(|u| u.cut_to);
        Ok(cut_to.map_or(len, |acknowledged| acknowledged.min(len)))
    }

    /// Drops from the WAL at `wal_path` the entries before `covered` — an
    /// [`Self::acknowledged_len`] read when a snapshot that now holds them
    /// was taken — and keeps those appended since, behind `head`: what a
    /// flush does once it wrote that snapshot without holding this lock.
    ///
    /// With nothing to keep and no `head`, the file is emptied in place
    /// ([`wal_truncate`]). Otherwise it is replaced whole — `head`, then the
    /// acknowledged entries from `covered` on, written beside it, renamed
    /// over it, the directory synced — so a stop at any point leaves either
    /// the old file or the new one. Either way it then holds nothing a
    /// failed append left ([`Self::emptied`], [`Self::replaced`]). A
    /// replacement that fails may have failed at the directory sync, with
    /// the new file in place: the directory is remembered as not synced, as
    /// a reset's is.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Index`] if the file cannot be read, emptied or
    /// replaced; [`Error::CollectionDropped`] if its collection was dropped
    /// ([`Self::alive`]).
    pub(crate) fn keep_after(
        &mut self,
        wal_path: &Path,
        covered: u64,
        head: &[u8],
        context: &str,
    ) -> Result<()> {
        let _alive = self.alive()?;
        let end = self.acknowledged_len(wal_path, context)?;
        if end <= covered && head.is_empty() {
            wal_truncate(wal_path, context)?;
            self.emptied(wal_path);
            return Ok(());
        }
        let data = read_or_empty(wal_path, context)?;
        let kept = kept_range(data.len(), covered, end);
        let mut bytes = Vec::with_capacity(head.len() + kept.len());
        bytes.extend_from_slice(head);
        bytes.extend_from_slice(&data[kept]);
        if let Err(e) = crate::storage::atomic_write::atomic_write(wal_path, &bytes) {
            self.directory_not_synced(wal_path);
            return Err(Error::Index(format!("{context} replace: {e}")));
        }
        self.replaced(wal_path);
        Ok(())
    }

    /// Records that the WAL at `wal_path` holds nothing a failed append
    /// left: it was just emptied behind a snapshot, replaced whole, or cut
    /// by an open where its replay stopped. The length remembered for it —
    /// a length of the file it no longer is — is forgotten, and the
    /// refusal it stood for with it.
    ///
    /// A directory that was not synced is not forgotten here: emptying a
    /// file does not put its name on disk. Only a directory sync does
    /// ([`Self::restore`]).
    pub(crate) fn emptied(&mut self, wal_path: &Path) {
        let key = self.tail.key(wal_path);
        let Some(unsettled) = self.tail.unsettled.get_mut(&key) else {
            return;
        };
        unsettled.cut_to = None;
        if !unsettled.directory_unsynced {
            self.tail.unsettled.remove(&key);
        }
    }

    /// Records that the WAL at `wal_path` was replaced whole by a file
    /// whose name is in its directory on disk — written beside it, renamed
    /// over it, the directory synced. Nothing remembered of the file it
    /// was holds of the one it is.
    pub(crate) fn replaced(&mut self, wal_path: &Path) {
        let key = self.tail.key(wal_path);
        self.tail.unsettled.remove(&key);
    }
}

/// The bytes of the file at `wal_path`; none when there is no file.
fn read_or_empty(wal_path: &Path, context: &str) -> Result<Vec<u8>> {
    match std::fs::read(wal_path) {
        Ok(data) => Ok(data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(Error::Index(format!("{context} read: {e}"))),
    }
}

/// The bytes of a WAL `len` long that a flush keeps: from `covered` to the
/// end of its acknowledged entries `end`, both clamped to the file.
fn kept_range(len: usize, covered: u64, end: u64) -> std::ops::Range<usize> {
    let end = usize::try_from(end).map_or(len, |end| end.min(len));
    let start = usize::try_from(covered).map_or(end, |covered| covered.min(end));
    start..end
}

/// Flushes the `BufWriter` and fsyncs the underlying file.
fn flush_wal(w: &mut BufWriter<std::fs::File>, wal_path: &Path, context: &str) -> Result<()> {
    #[cfg(test)]
    fault::torn_flush(w, context).map_err(|e| Error::Index(format!("{context} flush: {e}")))?;
    w.flush()
        .map_err(|e| Error::Index(format!("{context} flush: {e}")))?;
    #[cfg(test)]
    io_counters::record_flush(wal_path, context);
    #[cfg(test)]
    fault::fsync(context).map_err(|e| Error::Index(format!("{context} fsync: {e}")))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| Error::Index(format!("{context} fsync: {e}")))?;
    #[cfg(test)]
    io_counters::record_sync(wal_path, context);
    let _ = wal_path;
    Ok(())
}

/// Cuts the WAL at `wal_path` back to `start` and fsyncs the truncation,
/// logging either way.
///
/// The file is truncated through a handle of its own, as [`wal_truncate`]
/// and [`truncate_torn_tail`] do — an append-mode handle may not resize a
/// file on every platform.
fn roll_back(wal_path: &Path, start: u64, context: &str) -> std::io::Result<()> {
    #[cfg(test)]
    let rolled_back = fault::rollback(context).and_then(|()| cut_wal_to(wal_path, start, context));
    #[cfg(not(test))]
    let rolled_back = cut_wal_to(wal_path, start, context);
    match &rolled_back {
        Ok(()) => tracing::warn!(kept_bytes = start, "{context} append rolled back"),
        Err(error) => tracing::error!(
            %error,
            kept_bytes = start,
            "{context} append could not be rolled back"
        ),
    }
    rolled_back
}

/// Cuts the WAL at `wal_path` down to `len` bytes and fsyncs it.
///
/// Only ever shortens. A file already that short is fsynced and left as it
/// is — whatever shortened it, lengthening it would pad it with zero bytes
/// no replay reads past — and so is a file that is not there: neither holds
/// a byte past `len`.
fn cut_wal_to(wal_path: &Path, len: u64, context: &str) -> std::io::Result<()> {
    let file = match std::fs::OpenOptions::new().write(true).open(wal_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > len {
        file.set_len(len)?;
    }
    #[cfg(test)]
    fault::truncate_sync(context)?;
    #[cfg(not(test))]
    let _ = context;
    file.sync_all()
}

/// Truncates the WAL file to zero length and fsyncs the truncation.
/// A missing file is a no-op.
///
/// The fsync matches `storage::mmap::wal_replay`'s `truncate_wal`
/// and compaction's WAL reclaim: without it a lost truncation can leave
/// stale tail bytes past newly appended entries on disk — recoverable only
/// because both replays happen to be idempotent, which this fsync stops
/// relying on.
///
/// # Errors
///
/// Returns [`Error::Index`] if the file exists but cannot be truncated
/// or synced.
pub(crate) fn wal_truncate(wal_path: &Path, context: &str) -> Result<()> {
    if !wal_path.exists() {
        return Ok(());
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(wal_path)
        .map_err(|e| Error::Index(format!("{context} truncate open: {e}")))?;
    file.set_len(0)
        .map_err(|e| Error::Index(format!("{context} truncate: {e}")))?;
    file.sync_all()
        .map_err(|e| Error::Index(format!("{context} truncate fsync: {e}")))?;
    #[cfg(test)]
    io_counters::record_sync(wal_path, context);
    Ok(())
}

/// What a replay read of a WAL's bytes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Replayed {
    /// Entries applied.
    pub(crate) entries: u64,
    /// Where the replay stopped: the end of the last entry it read whole.
    /// Short of the data's length, the rest is a torn tail
    /// ([`truncate_torn_tail`]).
    pub(crate) good_len: usize,
}

/// A frame a replay found whole in a WAL's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    /// Where its body is in the data.
    pub(crate) body: std::ops::Range<usize>,
    /// Where it ends: behind its CRC, or behind its body for a frame an
    /// earlier version wrote.
    pub(crate) end: usize,
    /// Whether its CRC is the CRC of its bytes; `true` for a frame an
    /// earlier version wrote, which carries none.
    pub(crate) intact: bool,
}

/// The frame at `pos`, or `None` where a replay stops: at the end of the
/// data, or at a torn tail (logged at `warn`) — too few bytes left for a
/// length prefix, or for the body and the CRC the prefix declares. What a
/// crash during an append leaves.
pub(crate) fn next_entry(data: &[u8], pos: usize, context: &str) -> Option<Frame> {
    if pos >= data.len() {
        return None;
    }
    let Some(prefix) = data.get(pos..pos + 4) else {
        tracing::warn!("{context} truncated at offset {pos}: not enough bytes for length prefix");
        return None;
    };
    let declared = u32::from_le_bytes(prefix.try_into().ok()?);
    let crc_len = if declared & CRC_FRAME == 0 { 0 } else { 4 };
    let body = pos + 4..pos + 4 + (declared & !CRC_FRAME) as usize;
    let end = body.end + crc_len;
    if end > data.len() {
        tracing::warn!(
            "{context} truncated at offset {}: declared {} bytes but only {} remain",
            body.start,
            end - body.start,
            data.len() - body.start
        );
        return None;
    }
    let intact =
        crc_len == 0 || data[body.end..end] == crc32_hash(&data[pos..body.end]).to_le_bytes();
    Some(Frame { body, end, intact })
}

/// Hands `body`, a frame's, to `apply`, or answers why it is no entry: a
/// frame whose CRC is not the CRC of its bytes, or an empty body.
fn read_entry(
    body: &[u8],
    intact: bool,
    apply: &mut impl FnMut(&[u8]) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    if !intact {
        return Err("a frame whose CRC is not the CRC of its bytes".to_owned());
    }
    if body.is_empty() {
        return Err("an empty body".to_owned());
    }
    apply(body)
}

/// Whether `frame`, which is no entry, is a torn tail: its bytes are zeros
/// from some offset to the end of the data ([`ends_in_zeros`]), or it is
/// the last frame of the data and fails its CRC — what a crash leaves of
/// an append whose bytes did not all reach the disk.
fn torn(data: &[u8], pos: usize, frame: &Frame, context: &str) -> bool {
    if ends_in_zeros(data, pos, frame.end, context) {
        return true;
    }
    let last_and_broken = !frame.intact && frame.end == data.len();
    if last_and_broken {
        tracing::warn!(
            "{context} ends, from offset {pos}, in a frame that fails its CRC: a torn tail"
        );
    }
    last_and_broken
}

/// A whole frame of a WAL whose body is no entry of that WAL: corruption,
/// not a torn tail ([`replay_frames`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotAnEntry {
    /// Where the frame begins: its length prefix.
    pub(crate) offset: usize,
    /// Why its body is no entry.
    pub(crate) why: String,
}

impl NotAnEntry {
    /// What an open says of it: the file, the offset and why.
    pub(crate) fn describe(&self, context: &str, wal_path: &Path) -> String {
        format!(
            "{context} {}: the entry at offset {} is whole and is no entry ({}); a crash \
             leaves only the last entry of a file short, or ending the file in zero bytes, \
             so the open neither cuts nor skips it or the entries after it",
            wal_path.display(),
            self.offset,
            self.why
        )
    }
}

/// Replays the frames of `data`, a WAL's bytes, from `start`: the one
/// replay rule of the edge, BM25 and sparse WALs. Each frame's body is
/// handed to `apply`, which applies it, or answers why it is no entry —
/// once its CRC is the CRC of its bytes ([`frame`]); a frame an earlier
/// version wrote carries none, and its body is handed on as it is.
///
/// - A frame cut short at the end of the data — too few bytes for its
///   length prefix, or for the body and the CRC the prefix declares — is a
///   torn tail, what a crash during an append leaves: the replay stops
///   before it, and the open cuts it off once it kept it
///   ([`truncate_torn_tail`]). So is a frame that is no entry — its CRC
///   fails, or its body does not decode — whose bytes are zeros from some
///   offset to the end of the data ([`ends_in_zeros`]), or that is the
///   last frame and fails its CRC: what a crash leaves of an append whose
///   length reached the disk before all its bytes did. A length prefix
///   damaged into declaring more bytes than the file holds reads the same
///   way; the bytes cut are kept.
/// - Any other whole frame that is no entry — its CRC fails, its body is
///   empty, an unknown opcode, longer or shorter than its opcode's entry,
///   bytes that do not decode — is corruption: no crash leaves it, and an
///   entry after it may be acknowledged. The replay stops with
///   [`NotAnEntry`]; nothing is cut or skipped, and each WAL's open says
///   what follows (`STORAGE_FORMAT`, "Torn tail vs mid-stream corruption").
pub(crate) fn replay_frames(
    data: &[u8],
    start: usize,
    context: &str,
    mut apply: impl FnMut(&[u8]) -> std::result::Result<(), String>,
) -> std::result::Result<Replayed, NotAnEntry> {
    let mut replayed = Replayed {
        entries: 0,
        good_len: start.min(data.len()),
    };
    while let Some(frame) = next_entry(data, replayed.good_len, context) {
        let pos = replayed.good_len;
        if let Err(why) = read_entry(&data[frame.body.clone()], frame.intact, &mut apply) {
            if torn(data, pos, &frame, context) {
                break;
            }
            return Err(NotAnEntry { offset: pos, why });
        }
        replayed.entries += 1;
        replayed.good_len = frame.end;
    }
    Ok(replayed)
}

/// Whether the frame of `data` at `pos`, ending at `end`, which is no
/// entry, is a torn tail (logged at `warn`): from some offset before its
/// end the data is zero bytes to its end — the frame is the last, or the
/// frames after it are zeros too. That is what a crash leaves of an append
/// whose length prefix reached the disk before all its bytes did, and of
/// the zeros a file system gives the bytes a crash kept from it. A whole
/// frame that is no entry and does not end the data in zero bytes is no
/// torn tail ([`replay_frames`]).
fn ends_in_zeros(data: &[u8], pos: usize, end: usize, context: &str) -> bool {
    let zeros_from = data
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |last| last + 1);
    let torn = zeros_from < end;
    if torn {
        tracing::warn!(
            "{context} ends, from offset {pos}, in an entry it cannot read whose bytes are \
             zeros from offset {} to the end: a torn tail",
            zeros_from.max(pos)
        );
    }
    torn
}

/// The id an entry body holds after its opcode — `rest`, exactly 8 bytes,
/// little-endian — or why it is no such entry.
pub(crate) fn id_entry(rest: &[u8]) -> std::result::Result<u64, String> {
    <[u8; 8]>::try_from(rest)
        .map(u64::from_le_bytes)
        .map_err(|_| format!("an id entry of {} bytes, not 8", rest.len()))
}

/// Cuts the WAL at `wal_path` where its replay stopped: `data` is what the
/// replay read of the file, `good_len` the end of the last entry it read
/// whole. A file read to its end is not touched.
///
/// A replay stops at the first entry it cannot read whole, and an open
/// that left the rest in the file would have every later append written
/// behind it: acknowledged, and never read again. So the open cuts the
/// file there. What it cuts is the only copy of whatever those bytes were,
/// so they are first kept beside the file, durably, in
/// `<file name>.unreadable-<unix milliseconds>`
/// ([`keep_bytes_beside`]).
///
/// The caller holds the WAL's append lock: no append lands between the
/// read of `data` and the cut.
///
/// # Errors
///
/// Returns [`Error::Index`] if the bytes cannot be kept — nothing is cut
/// then — or if the cut or its fsync fails. The open fails either way: a
/// file that still holds the tail takes no append.
pub(crate) fn truncate_torn_tail(
    wal_path: &Path,
    good_len: usize,
    data: &[u8],
    context: &str,
) -> Result<()> {
    let Some(unreadable) = data.get(good_len..).filter(|rest| !rest.is_empty()) else {
        return Ok(());
    };
    let kept = keep_bytes_beside(wal_path, unreadable).map_err(|e| {
        Error::Index(format!(
            "{context} holds {} bytes its replay cannot read, and they could not be kept \
             beside it ({e}): nothing was cut",
            unreadable.len()
        ))
    })?;
    #[cfg(test)]
    let cut = fault::cut(context).and_then(|()| cut_wal_to(wal_path, good_len as u64, context));
    #[cfg(not(test))]
    let cut = cut_wal_to(wal_path, good_len as u64, context);
    cut.map_err(|e| {
        Error::Index(format!(
            "{context} holds {} bytes its replay cannot read, kept in {}, and could not be \
             cut back to {good_len} bytes ({e})",
            unreadable.len(),
            kept.display()
        ))
    })?;
    tracing::warn!(
        kept = %kept.display(),
        cut_bytes = unreadable.len(),
        kept_bytes = good_len,
        "{context} cut where its replay stopped; the bytes it could not read are kept"
    );
    Ok(())
}

/// Test-only counters for the WAL syscalls this module performs.
///
/// They exist to prove a batching claim structurally rather than by timing:
/// "N documents cost one open, one flush and one fsync" is a statement about
/// syscalls, and asserting it on a stopwatch would be an SSD benchmark, not a
/// proof.
///
/// # Why thread-local, and why `#[cfg(test)]`
///
/// A process-global counter is unusable here: the lib test binary holds well
/// over a thousand tests that reach this module through `upsert` / `add_edge`,
/// and CI runs them single-threaded (`--test-threads=1`) while a local
/// `cargo test` does not. A global would therefore be green on CI and flaky
/// locally. Per-thread `Cell`s scope the count to the code under test — the
/// same reasoning `alloc_guard` already applies to its own scoped state.
///
/// `#[cfg(test)]` keeps every byte of this out of non-test builds, and
/// `wal_framing` is `pub(crate)`, so none of it can reach the public API.
///
/// # What these counts do and do not prove
///
/// They prove batching. They do NOT prove durability ordering: that the fsync
/// happened before `Ok` was returned, and before the in-memory index was
/// mutated, is a separate claim needing a separate test.
///
/// Two further limits, stated rather than glossed:
///
/// * [`wal_truncate`] opens the file through its own `OpenOptions`, so its
///   open and set_len are invisible here; its fsync IS counted, because the
///   truncation's durability barrier is the property under test.
/// * The counters only observe the calling thread. That is sound for the bulk
///   payload path, which walks its points sequentially, and a future
///   parallelisation would make the assertion fail loudly rather than silently.
#[cfg(test)]
#[path = "io_counters_tests.rs"]
pub(crate) mod io_counters;

/// Faults and hooks a test injects into an append. See the module.
#[cfg(test)]
#[path = "wal_fault_hooks.rs"]
pub(crate) mod fault;

#[cfg(test)]
#[path = "wal_framing_tests.rs"]
mod wal_framing_tests;

#[cfg(test)]
#[path = "wal_replay_tests.rs"]
mod wal_replay_tests;

#[cfg(test)]
#[path = "wal_crc_frame_tests.rs"]
mod wal_crc_frame_tests;
