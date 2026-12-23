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
//! The logs of the indexes (`index/wal_framing.rs`) keep the same rule over
//! files they open for each append. This one keeps its file open and holds
//! records back in a writer until a barrier.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use super::log_payload::DurabilityMode;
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

/// A store's log, open for appends. See the module documentation.
pub(super) struct AppendLog {
    /// What the log is called in messages, and what a test arms a fault for.
    name: &'static str,
    writer: BufWriter<Arc<File>>,
    /// Where the accepted records end: in the file, or in what the writer
    /// holds behind it.
    end: u64,
    /// Bytes of a refused batch may be behind [`Self::end`], in the file.
    uncut: bool,
}

impl AppendLog {
    /// Opens the log at `path`, creating it if it is not there.
    ///
    /// # Errors
    ///
    /// The I/O error of the open.
    pub(super) fn open(path: &Path, name: &'static str) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let end = file.metadata()?.len();
        Ok(Self {
            name,
            writer: BufWriter::new(Arc::new(file)),
            end,
            uncut: false,
        })
    }

    /// Where the accepted records end, and the next one starts.
    pub(super) fn end(&self) -> u64 {
        self.end
    }

    /// Appends `records`, all of them or none, and returns where they
    /// start.
    ///
    /// # Errors
    ///
    /// The I/O error of the write or of `barrier`: the log is then as if
    /// the batch had never been written. Or that of the cut a failed batch
    /// still needs, with nothing written.
    pub(super) fn append(&mut self, records: &[u8], barrier: Barrier) -> io::Result<u64> {
        self.settle()?;
        let start = self.end;
        if let Err(refused) = self.write(records).and_then(|()| self.reach(barrier)) {
            self.uncut = true;
            if let Err(error) = self.settle() {
                tracing::error!(%error, "the next open may replay a refused write");
            }
            return Err(refused);
        }
        self.end += records.len() as u64;
        Ok(start)
    }

    /// Brings every record accepted so far to `barrier`.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush or the sync; or that of the cut a failed
    /// batch still needs.
    pub(super) fn barrier(&mut self, barrier: Barrier) -> io::Result<()> {
        self.settle()?;
        self.reach(barrier)
    }

    /// Makes every record accepted so far readable in the file, without
    /// waiting for a log that has to be cut: the bytes to cut are behind
    /// them all.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush.
    pub(super) fn expose(&mut self) -> io::Result<()> {
        self.reach(Barrier::Flushed)
    }

    /// Shortens the log to `len` bytes, durably: its records from there on
    /// are no longer needed, or cannot be read.
    ///
    /// # Errors
    ///
    /// The I/O error of the flush, the truncation or its sync.
    pub(super) fn cut_to(&mut self, len: u64) -> io::Result<()> {
        // What the writer holds is dropped by the cut below, not left to
        // land behind it.
        self.end = self.end.min(len);
        self.uncut = true;
        self.settle()
    }

    /// Takes a refused batch off the log if one is still on it.
    fn settle(&mut self) -> io::Result<()> {
        if !self.uncut {
            return Ok(());
        }
        self.cut_back().map_err(|error| {
            let name = self.name;
            io::Error::new(
                error.kind(),
                format!(
                    "{name} refuses writes: a refused write left bytes in it that cannot be \
                     removed ({error}); every write tries again"
                ),
            )
        })?;
        self.uncut = false;
        Ok(())
    }

    /// Drops everything behind [`Self::end`]: from the writer first, then
    /// from the file.
    fn cut_back(&mut self) -> io::Result<()> {
        let file = Arc::clone(self.writer.get_ref());
        let len = file.metadata()?.len();
        let empty = BufWriter::with_capacity(self.writer.capacity(), Arc::clone(&file));
        // Taken apart, not dropped: a drop would write what the writer holds.
        let (_, held) = std::mem::replace(&mut self.writer, empty).into_parts();
        if len < self.end {
            // A flush that stopped before the refused batch: the file holds
            // none of it, and the writer the rest of the records before it.
            let held = held.unwrap_or_else(io::WriterPanicked::into_inner);
            let accepted = usize::try_from(self.end - len).unwrap_or(usize::MAX);
            return self.writer.write_all(&held[..accepted.min(held.len())]);
        }
        #[cfg(test)]
        fault::rollback(self.name)?;
        if len > self.end {
            truncate_append_file(&file, self.end)?;
        }
        #[cfg(test)]
        fault::truncate_sync(self.name)?;
        file.sync_all()
    }

    fn write(&mut self, records: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        fault::torn_write(&mut self.writer, records, self.name)?;
        self.writer.write_all(records)
    }

    fn reach(&mut self, barrier: Barrier) -> io::Result<()> {
        if barrier == Barrier::Held {
            return Ok(());
        }
        #[cfg(test)]
        fault::torn_kept_flush(&mut self.writer, self.name)?;
        self.writer.flush()?;
        if barrier == Barrier::Synced {
            #[cfg(test)]
            fault::fsync(self.name)?;
            self.writer.get_ref().sync_all()?;
        }
        Ok(())
    }
}

/// Shortens `file` to `len` bytes.
#[cfg(not(windows))]
fn truncate_append_file(file: &File, len: u64) -> io::Result<()> {
    file.set_len(len)
}

/// Shortens `file` to `len` bytes.
///
/// An append-only Windows handle lacks the right to resize the file. Reopen
/// the same file by handle so a moved or replaced path cannot redirect repair.
#[cfg(windows)]
fn truncate_append_file(file: &File, len: u64) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        ReOpenFile, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    // SAFETY: ReOpenFile requires a live file handle.
    // - The File borrow keeps its owned handle open throughout this call.
    // Reason: reopen the original WAL with resize access, even if its path moved.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: from_raw_handle takes sole ownership of a valid file handle.
    // - ReOpenFile returned a fresh handle and its failure sentinel was checked.
    // Reason: File closes the handle on both success and failure of set_len.
    let repair_file = unsafe { File::from_raw_handle(handle) };
    repair_file.set_len(len)
}

#[cfg(test)]
#[path = "append_log_tests.rs"]
mod tests;
