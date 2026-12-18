//! Taking a refused batch back off a store's WAL.
//!
//! A store appends a batch through a `BufWriter` and then flushes and syncs
//! it. When the flush or the sync fails the store refuses the batch, yet
//! its bytes are still there: in the writer, which writes what it holds on
//! its next flush, or in the file, whose pages may reach the disk anyway.
//! Either way a refused batch could be replayed by the next open. The store
//! takes it back first ([`retract`]): its bytes leave the writer and the
//! file, and the file is synced at its length before the batch.

use std::fs::File;
use std::io::{self, BufWriter, Write};

/// Takes back off the WAL behind `wal` everything from `start` on: the
/// length of the WAL — its file and the bytes its writer held — before the
/// refused batch was written. Bytes the writer held before `start`, of
/// earlier records, are kept in it.
///
/// # Errors
///
/// The I/O error of the file's length, its truncation or its sync: the
/// batch may then still be in the file, and the caller logs that it may be
/// replayed.
pub(super) fn retract(wal: &mut BufWriter<File>, start: u64) -> io::Result<()> {
    let capacity = wal.capacity();
    let spare = wal.get_ref().try_clone()?;
    // Taken apart, not dropped: a drop would write what the writer holds.
    let (file, held) =
        std::mem::replace(wal, BufWriter::with_capacity(capacity, spare)).into_parts();
    let held = held.unwrap_or_else(io::WriterPanicked::into_inner);
    let file_len = file.metadata()?.len();
    if file_len > start {
        super::log_payload_io::truncate_append_file(&file, start)?;
        return file.sync_all();
    }
    let keep = usize::try_from(start - file_len).map_or(held.len(), |keep| keep.min(held.len()));
    wal.write_all(&held[..keep])
}
