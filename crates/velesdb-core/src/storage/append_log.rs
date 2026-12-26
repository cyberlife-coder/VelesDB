//! The append side of a store's log: `vectors.wal`, `payloads.log`.
//!
//! One rule for every write path of both logs, so that no record a store
//! acknowledged is lost behind the bytes of one it refused: a batch of
//! records goes in with [`AppendLog::append`], which writes it, runs its
//! barrier, and on any failure takes the whole batch back — out of the
//! writer, which would write what it holds at its next flush, and off the
//! file, whose replay stops at a record cut short. A log whose file cannot
//! be cut back takes nothing more until it can: every later append, and
//! every barrier, first tries the cut again and fails while it fails.
//!
//! A sync that fails says more than that its batch is refused: the system
//! may have dropped the pages it could not write, and marks them clean, so
//! that the next sync answers `Ok` without them. The records accepted since
//! the last sync that succeeded — a deferred batch's — would be a hole in the
//! file after a power cut, with every record behind it out of reach. So the
//! log remembers how much of it is synced, and once a sync failed it writes
//! the rest again, from the file, before it takes or syncs anything more.
//!
//! A write that several logs take part in can be refused by another one
//! after this one accepted it. [`AppendLog::cut_last`] takes its records off
//! again, which a full disk allows; where something else counts on them, or
//! a consumer of the log may have read them (`storage::log_readers`),
//! [`AppendLog::append_or_owe`] writes behind them what undoes them, and
//! where the disk refuses that, the log owes it: it writes it before it
//! takes anything more, at the next barrier, and when it is closed.
//!
//! A log is closed with its store, which a kept handle may keep after the
//! directory was given to another: a collection created there again, or the
//! same one opened by the next database. The file is then not the log's to
//! write or to cut, whatever it still holds: where no write that entered the
//! directory asks — when it is closed, or read — the log asks its directory's
//! life (`index::dir_life`).
//!
//! The logs of the indexes (`index/wal_framing.rs`) keep the same rule over
//! files they open for each append. This one keeps its file open and holds
//! records back in a writer until a barrier.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use super::log_payload::DurabilityMode;
use super::log_payload_io::read_exact_at;
use super::log_readers::{readers_of, LogReaders};
#[cfg(all(test, unix))]
use super::power_cut_hooks as power_cut;
use crate::index::dir_life::{life_for, DirLife};
#[cfg(test)]
use crate::index::wal_framing::fault;

/// The name of `vectors.wal`.
pub(crate) const VECTOR_LOG: &str = "vector WAL";
/// The name of `payloads.log`.
pub(crate) const PAYLOAD_LOG: &str = "payload WAL";

/// What is known of a batch once [`AppendLog::append`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Barrier {
    /// It may still be in the writer.
    Held,
    /// It is in the file.
    Flushed,
    /// It is on the disk.
    Synced,
}

impl From<DurabilityMode> for Barrier {
    fn from(mode: DurabilityMode) -> Self {
        match mode {
            DurabilityMode::Fsync => Self::Synced,
            DurabilityMode::FlushOnly => Self::Flushed,
            DurabilityMode::None => Self::Held,
        }
    }
}

/// Where a log ends at some moment. A position alone says nothing once the
/// log was emptied since: other records may end there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogPlace {
    /// How often the log was shortened to records it no longer needs.
    emptied: u64,
    at: u64,
}

/// A store's log, open for appends. See the module documentation.
pub(super) struct AppendLog {
    /// What the log is called in messages, and what a test arms a fault for.
    name: &'static str,
    writer: BufWriter<Arc<File>>,
    /// Where the accepted records end: in the file, or in what the writer
    /// holds behind it.
    end: u64,
    /// Who reads the log, told of [`Self::end`].
    readers: Arc<LogReaders>,
    /// The life of the log's directory, as it was when the log was opened.
    life: Arc<DirLife>,
    /// See [`LogPlace`].
    emptied: u64,
    /// Nothing before this is cut off: something on the disk counts on it.
    kept: u64,
    /// Records that undo accepted ones, which the log refused.
    owed: Vec<u8>,
    /// Bytes of a refused batch may be behind [`Self::end`], in the file.
    uncut: bool,
    /// How much of the file a sync that succeeded covers.
    synced: u64,
    /// A sync failed since: the bytes from [`Self::synced`] on may not be on
    /// the disk, whatever a later sync answers.
    doubted: bool,
    /// The same file, open to be cut and written in place: an append handle
    /// writes at the end only, and cannot resize the file on Windows.
    repair: File,
}

/// How much is written again at a time.
const REWRITE_CHUNK: usize = 1 << 16;

impl AppendLog {
    /// Opens the log at `path`, creating it if it is not there.
    ///
    /// # Errors
    ///
    /// The I/O error of the open.
    pub(super) fn open(path: &Path, name: &'static str) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let repair = OpenOptions::new().read(true).write(true).open(path)?;
        let end = file.metadata()?.len();
        // Nothing says that whoever wrote the file synced it.
        let on_disk = end == 0 || file.sync_all().is_ok();
        let readers = readers_of(path);
        readers.opened(end);
        Ok(Self {
            name,
            writer: BufWriter::new(Arc::new(file)),
            end,
            readers,
            life: life_for(path.parent().unwrap_or(path)),
            emptied: 0,
            kept: 0,
            owed: Vec::new(),
            uncut: false,
            synced: if on_disk { end } else { 0 },
            doubted: !on_disk,
            repair,
        })
    }

    /// Where the accepted records end, and the next one starts.
    pub(super) fn end(&self) -> u64 {
        self.end
    }

    /// The life of the log's directory, as it was when the log was opened.
    pub(super) fn life(&self) -> Arc<DirLife> {
        Arc::clone(&self.life)
    }

    /// Who reads the log from outside its store.
    pub(super) fn readers(&self) -> Arc<LogReaders> {
        Arc::clone(&self.readers)
    }

    /// Moves [`Self::end`], and what a cursor reads up to with it.
    fn accept(&mut self, end: u64) {
        self.end = end;
        self.readers.accept(end);
    }

    /// [`Self::end`], as [`Self::cut_last`] takes it.
    pub(super) fn place(&self) -> LogPlace {
        LogPlace {
            emptied: self.emptied,
            at: self.end,
        }
    }

    /// Keeps what the log holds now from [`Self::cut_last`]: a file that
    /// counts on it is about to be written.
    pub(super) fn keep(&mut self) {
        self.kept = self.end;
    }

    /// Cuts `written`, the appends of one write in their order, off the end
    /// of the log, and answers whether it could: `false`, with nothing cut,
    /// when another record is behind one of them, something counts on them, or
    /// a consumer of the log may have read them.
    ///
    /// # Errors
    ///
    /// The I/O error of the cut: the log takes nothing more until it is made.
    pub(super) fn cut_last(&mut self, written: &[Range<LogPlace>]) -> io::Result<bool> {
        let mut start = self.place();
        for append in written.iter().rev() {
            if append.end != start {
                return Ok(false);
            }
            start = append.start;
        }
        if start.at < self.kept {
            return Ok(false);
        }
        match self.readers().unless_read(|| self.shorten(start.at)) {
            Some(cut) => cut.map(|()| true),
            None => Ok(false),
        }
    }

    /// Appends `records`, which undo accepted ones, or owes them.
    ///
    /// # Errors
    ///
    /// As [`Self::append`]: the log then owes `records` (module doc).
    pub(super) fn append_or_owe(&mut self, records: &[u8], barrier: Barrier) -> io::Result<()> {
        let written = self.append(records, barrier);
        if written.is_err() {
            self.owed.extend_from_slice(records);
        }
        written.map(drop)
    }

    /// Appends `records`, all of them or none, and returns where they
    /// start.
    ///
    /// # Errors
    ///
    /// The I/O error of the write or of `barrier`: the log is then as if
    /// the batch had never been written. Or that of the repair a failure
    /// before it still needs, with nothing written.
    pub(super) fn append(&mut self, records: &[u8], barrier: Barrier) -> io::Result<u64> {
        self.settle()?;
        self.take(records, barrier)
    }

    /// [`Self::append`] to a log that owes nothing.
    fn take(&mut self, records: &[u8], barrier: Barrier) -> io::Result<u64> {
        let start = self.end;
        let end = start + records.len() as u64;
        let accepted = self.write(records).and_then(|()| self.reach(barrier, end));
        if let Err(refused) = accepted {
            self.uncut = true;
            if let Err(error) = self.mend() {
                tracing::error!(%error, "the next open may replay a refused write");
            }
            return Err(refused);
        }
        self.accept(end);
        Ok(start)
    }

    /// Brings every record accepted so far to `barrier`.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush or the sync: the records stay accepted,
    /// and the next barrier that succeeds covers them. Or that of the repair
    /// a failure before it still needs.
    pub(super) fn barrier(&mut self, barrier: Barrier) -> io::Result<()> {
        self.settle()?;
        self.reach(barrier, self.end)
    }

    /// Makes every record accepted so far readable in the file, without
    /// waiting for a log that has to be cut: the bytes to cut are behind
    /// them all.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush, or that the file is another store's while
    /// records are still in the writer.
    pub(super) fn expose(&mut self) -> io::Result<()> {
        if self.writer.buffer().is_empty() {
            return Ok(());
        }
        let life = Arc::clone(&self.life);
        let Some(_alive) = life.enter_to_close() else {
            return Err(io::Error::other(
                "the record was not written before the collection was dropped",
            ));
        };
        self.reach(Barrier::Flushed, self.end)
    }

    /// Fills `buf` with the accepted bytes from `at` on, wherever they are:
    /// in the file, or in the writer, which holds those behind the end of the
    /// file. Nothing is flushed, so a disk that takes no more changes nothing.
    ///
    /// # Errors
    ///
    /// The I/O error of the file, or `UnexpectedEof` past what was accepted.
    pub(super) fn read_accepted(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        let file_len = self.repair.metadata()?.len();
        let in_file = usize::try_from(file_len.saturating_sub(at))
            .map_or(buf.len(), |in_file| in_file.min(buf.len()));
        let (from_file, from_writer) = buf.split_at_mut(in_file);
        read_exact_at(&self.repair, from_file, at)?;
        if from_writer.is_empty() {
            return Ok(());
        }
        let skipped = usize::try_from(at.saturating_sub(file_len)).unwrap_or(usize::MAX);
        let held = self.writer.buffer().get(skipped..).unwrap_or_default();
        let held = held
            .get(..from_writer.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        from_writer.copy_from_slice(held);
        Ok(())
    }

    /// Brings the log to the disk, if it can be, before it is closed; nothing
    /// is written to the file of another store.
    pub(super) fn close(&mut self) {
        let life = Arc::clone(&self.life);
        if let Some(_alive) = life.enter_to_close() {
            let settled = self.settle();
            // One that cannot be settled still has what it accepted to write.
            let to_write = if settled.is_ok() {
                Ok(())
            } else {
                self.cut_back()
            };
            let written = to_write.and_then(|()| self.writer.flush());
            if let Err(error) = settled.and(written) {
                tracing::error!(
                    %error,
                    "{}: the next open may replay a refused write, or miss one that was not synced",
                    self.name
                );
            }
        }
        // What is left in the writer would be written by its drop.
        self.empty_writer();
        (self.uncut, self.doubted) = (false, false);
        self.owed.clear();
    }

    /// Takes what the writer holds out of it.
    fn empty_writer(&mut self) -> Vec<u8> {
        let file = Arc::clone(self.writer.get_ref());
        let empty = BufWriter::with_capacity(self.writer.capacity(), file);
        // Taken apart, not dropped: a drop would write what the writer holds.
        let (_, held) = std::mem::replace(&mut self.writer, empty).into_parts();
        held.unwrap_or_else(io::WriterPanicked::into_inner)
    }

    /// Shortens the log to `len` bytes, durably: its records from there on
    /// are no longer needed, or cannot be read.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush, the truncation or its sync.
    pub(super) fn cut_to(&mut self, len: u64) -> io::Result<()> {
        self.emptied += 1;
        self.kept = self.kept.min(len);
        self.shorten(len)
    }

    fn shorten(&mut self, len: u64) -> io::Result<()> {
        // What the writer holds is dropped by the cut below, not left to
        // land behind it.
        self.accept(self.end.min(len));
        self.uncut = true;
        self.settle()
    }

    /// Repairs what a failure left ([`Self::mend`]), and writes what the log
    /// owes.
    fn settle(&mut self) -> io::Result<()> {
        self.mend()?;
        if self.owed.is_empty() {
            return Ok(());
        }
        let owed = std::mem::take(&mut self.owed);
        if let Err(error) = self.take(&owed, Barrier::Synced) {
            self.owed = owed;
            let name = self.name;
            let why = "what undoes a refused write cannot be written";
            return Err(refuses(name, why, &error));
        }
        // Behind what it undoes, and inside the range of the append it lets
        // through.
        self.keep();
        Ok(())
    }

    /// Takes a refused batch off the log if one is still on it, and writes
    /// again what a failed sync leaves in doubt.
    fn mend(&mut self) -> io::Result<()> {
        if !self.uncut && !self.doubted {
            return Ok(());
        }
        self.repair().map_err(|error| {
            let why = if self.uncut {
                "a refused write left bytes in it that cannot be removed"
            } else {
                "a sync of it failed, and what it holds since the one before cannot be written \
                 again"
            };
            refuses(self.name, why, &error)
        })
    }

    /// [`Self::mend`]: the cut, the rewrite, then one sync of both.
    fn repair(&mut self) -> io::Result<()> {
        if self.uncut {
            self.cut_back()?;
        }
        let in_file = self.writer.get_ref().metadata()?.len().min(self.end);
        if self.doubted {
            self.write_again(self.synced, in_file)?;
        }
        #[cfg(test)]
        let synced = fault::truncate_sync(self.name).and_then(|()| self.repair.sync_all());
        #[cfg(not(test))]
        let synced = self.repair.sync_all();
        self.note_sync(synced, in_file)?;
        (self.uncut, self.doubted) = (false, false);
        Ok(())
    }

    /// Drops everything behind [`Self::end`]: from the writer first, then
    /// from the file. The cut is not synced.
    fn cut_back(&mut self) -> io::Result<()> {
        let len = self.writer.get_ref().metadata()?.len();
        let held = self.empty_writer();
        if len < self.end {
            // A flush that stopped before the refused batch: the file holds
            // none of it, and the writer the rest of the records before it.
            let accepted = usize::try_from(self.end - len).unwrap_or(usize::MAX);
            return self.writer.write_all(&held[..accepted.min(held.len())]);
        }
        #[cfg(test)]
        fault::rollback(self.name)?;
        if len > self.end {
            self.repair.set_len(self.end)?;
            #[cfg(all(test, unix))]
            power_cut::cut(&self.repair, self.end);
        }
        self.synced = self.synced.min(self.end);
        Ok(())
    }

    /// Writes the bytes of the file from `from` to `to` again, where they
    /// are, so that the next sync has them to write.
    fn write_again(&mut self, from: u64, to: u64) -> io::Result<()> {
        let mut chunk = Vec::with_capacity(REWRITE_CHUNK);
        let mut at = from;
        while at < to {
            chunk.clear();
            self.repair.seek(SeekFrom::Start(at))?;
            let wanted = (to - at).min(REWRITE_CHUNK as u64);
            let read = (&self.repair).take(wanted).read_to_end(&mut chunk)? as u64;
            if read < wanted {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.repair.seek(SeekFrom::Start(at))?;
            self.repair.write_all(&chunk)?;
            #[cfg(all(test, unix))]
            power_cut::wrote_again(&self.repair, at..at + read);
            at += read;
        }
        Ok(())
    }

    fn write(&mut self, records: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        fault::torn_write(&mut self.writer, records, self.name)?;
        self.writer.write_all(records)
    }

    /// Brings what was written, `end` bytes with what is before it, to
    /// `barrier`.
    fn reach(&mut self, barrier: Barrier, end: u64) -> io::Result<()> {
        if barrier == Barrier::Held {
            return Ok(());
        }
        #[cfg(test)]
        fault::torn_kept_flush(&mut self.writer, self.name)?;
        self.writer.flush()?;
        if barrier == Barrier::Synced {
            #[cfg(test)]
            let synced = fault::fsync(self.name).and_then(|()| self.writer.get_ref().sync_all());
            #[cfg(not(test))]
            let synced = self.writer.get_ref().sync_all();
            self.note_sync(synced, end)?;
        }
        Ok(())
    }

    /// Remembers the answer of a sync of a file `len` bytes long.
    fn note_sync(&mut self, synced: io::Result<()>, len: u64) -> io::Result<()> {
        #[cfg(all(test, unix))]
        power_cut::synced(&self.repair, synced.is_ok());
        match &synced {
            Ok(()) => self.synced = len,
            Err(_) => self.doubted = true,
        }
        synced
    }
}

impl Drop for AppendLog {
    fn drop(&mut self) {
        self.close();
        self.readers.closed();
    }
}

/// The refusal of a log that has something to repair first.
fn refuses(name: &str, why: &str, error: &io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{name} refuses writes: {why} ({error}); every write tries again"),
    )
}

#[cfg(test)]
#[path = "append_log_tests.rs"]
mod tests;
