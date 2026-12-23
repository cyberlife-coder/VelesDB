//! Sparse index WAL replay logic.
//!
//! Extracted from `persistence.rs` to reduce NLOC below the 500 threshold.

use super::inverted_index::SparseInvertedIndex;
use super::load_fault::LoadFault;
use super::persistence_generation::{committed_generation_for_wal, WalBase};
use super::persistence_unpaired::with_true_lengths;
use super::types::SparseVector;
use crate::error::{Error, Result};
use crate::index::wal_appender::{appender_for, WalAppender, WalKind, WalTail};
use crate::index::wal_framing;
use crate::storage::atomic_write::{atomic_write, sync_parent_directory};

use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

pub(super) const WAL_OP_UPSERT: u8 = 0x01;
pub(super) const WAL_OP_DELETE: u8 = 0x02;
const WAL_HEADER_MAGIC: [u8; 4] = *b"VSWL";
const WAL_HEADER_VERSION: u8 = 1;
const WAL_HEADER_LEN: usize = 13;

/// Error-message context of an append, shared with the framing helpers.
const APPEND_CTX: &str = "sparse WAL";

/// The append lock of the sparse WALs in `dir`: the one a collection of
/// that directory appends under at runtime and at its open, so what a fault
/// left unsettled in one of the files is seen by every writer of it
/// (`index::wal_appender`). The functions of this module that take only a
/// path take it for the file's directory; the `*_in` functions are given it.
pub(crate) fn appender_in(dir: &Path) -> Arc<WalAppender> {
    appender_for(dir, WalKind::Sparse)
}

/// [`appender_in`] the directory of the WAL at `wal_path`.
fn appender_of(wal_path: &Path) -> Arc<WalAppender> {
    match wal_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => appender_in(dir),
        _ => appender_in(Path::new(".")),
    }
}

// ---------------------------------------------------------------------------
// Byte-parsing helpers
// ---------------------------------------------------------------------------

/// Reads a little-endian `u64` from `data[pos..pos+8]`.
#[inline]
pub(super) fn read_le_u64(data: &[u8], pos: usize, context: &str) -> Result<u64> {
    data.get(pos..pos + 8)
        .and_then(|b| b.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| Error::SparseIndexError(format!("{context} at offset {pos}")))
}

/// Reads a little-endian `f32` from `data[pos..pos+4]`.
#[inline]
pub(super) fn read_le_f32(data: &[u8], pos: usize, context: &str) -> Result<f32> {
    data.get(pos..pos + 4)
        .and_then(|b| b.try_into().ok())
        .map(f32::from_le_bytes)
        .ok_or_else(|| Error::SparseIndexError(format!("{context} at offset {pos}")))
}

// ---------------------------------------------------------------------------
// WAL write operations
// ---------------------------------------------------------------------------

/// Appends a batch of upsert entries under ONE open + ONE durability barrier.
///
/// The batched counterpart of [`wal_append_upsert`]: calling that in a loop
/// costs one `open` and one fsync PER ENTRY; here every frame is buffered
/// through a single writer and `flush_wal` runs once at the end. Frame
/// encoding is byte-identical to the single-entry path, so replay cannot
/// tell them apart. An empty batch writes nothing and never opens the file.
///
/// # Errors
///
/// Returns an error if the WAL file cannot be opened or written. Entries
/// buffered before the error are only durable up to the last completed
/// `flush_wal`, exactly like a crash between single-entry appends.
pub fn wal_append_upsert_batch(wal_path: &Path, entries: &[(u64, &SparseVector)]) -> Result<()> {
    wal_append_upsert_batch_in(&mut appender_of(wal_path).lock(), wal_path, entries)
}

/// [`wal_append_upsert_batch`] under the append lock the caller holds. The
/// batch is in the file whole, or the file is as it was.
///
/// # Errors
///
/// As [`wal_append_upsert_batch`].
fn wal_append_upsert_batch_in(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    entries: &[(u64, &SparseVector)],
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    append_through(tail, wal_path, |w| write_upserts(w, entries)).map(|_| ())
}

/// Writes one framed upsert entry per element of `entries`, without flushing.
fn write_upserts(w: &mut BufWriter<std::fs::File>, entries: &[(u64, &SparseVector)]) -> Result<()> {
    entries
        .iter()
        .try_for_each(|(point_id, vector)| write_upsert_entry(w, *point_id, vector))
}

/// Writes one framed upsert entry, without flushing.
fn write_upsert_entry(
    w: &mut BufWriter<std::fs::File>,
    point_id: u64,
    vector: &SparseVector,
) -> Result<()> {
    let nnz = upsert_nnz(vector.nnz())?;
    let mut body = Vec::with_capacity(compute_upsert_entry_len(nnz)? as usize);
    body.push(WAL_OP_UPSERT);
    body.extend_from_slice(&point_id.to_le_bytes());
    body.extend_from_slice(&nnz.to_le_bytes());
    for (&idx, &val) in vector.indices.iter().zip(vector.values.iter()) {
        body.extend_from_slice(&idx.to_le_bytes());
        body.extend_from_slice(&val.to_le_bytes());
    }
    write_frame(w, &body)
}

/// Appends a batch of delete entries under ONE open + ONE durability barrier.
///
/// The batched counterpart of [`wal_append_delete`], with the same frame
/// encoding; see [`wal_append_upsert_batch`] for the batching contract.
///
/// # Errors
///
/// Returns an error if the WAL file cannot be opened or written.
pub fn wal_append_delete_batch(wal_path: &Path, ids: &[u64]) -> Result<()> {
    wal_append_delete_batch_in(&mut appender_of(wal_path).lock(), wal_path, ids)
}

/// [`wal_append_delete_batch`] under the append lock the caller holds. The
/// batch is in the file whole, or the file is as it was.
///
/// # Errors
///
/// As [`wal_append_delete_batch`].
fn wal_append_delete_batch_in(tail: &mut WalTail<'_>, wal_path: &Path, ids: &[u64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    append_through(tail, wal_path, |w| write_deletes(w, ids)).map(|_| ())
}

/// Writes one framed delete entry per id, without flushing.
fn write_deletes(w: &mut BufWriter<std::fs::File>, ids: &[u64]) -> Result<()> {
    ids.iter().try_for_each(|point_id| {
        let mut body = Vec::with_capacity(1 + 8);
        body.push(WAL_OP_DELETE);
        body.extend_from_slice(&point_id.to_le_bytes());
        write_frame(w, &body)
    })
}

/// Writes `body` as one frame (`wal_framing::frame`): its length prefix,
/// the body, and the CRC of both.
fn write_frame(w: &mut BufWriter<std::fs::File>, body: &[u8]) -> Result<()> {
    let framed = wal_framing::frame(body)
        .map_err(|why| Error::SparseIndexError(format!("WAL entry not written: {why}")))?;
    wal_write(w, &framed)
}

/// Appends an upsert entry to the sparse WAL.
///
/// # Errors
///
/// Returns an error if the WAL file cannot be opened or written.
pub fn wal_append_upsert(wal_path: &Path, point_id: u64, vector: &SparseVector) -> Result<()> {
    wal_append_upsert_batch(wal_path, &[(point_id, vector)])
}

/// Appends to the sparse WAL at `wal_path` what `write` buffers, behind
/// one flush and one fsync.
///
/// A sparse upsert/delete is acknowledged only after this returns `Ok`, and the
/// sparse vectors live nowhere else — a lost WAL entry is not rebuilt from any
/// snapshot or payload. So the acked append path must be durable against power
/// loss, exactly like the BM25 and edge WALs: this delegates to the shared
/// `WalTail::append` (a single `flush` + `sync_all`) rather than a
/// buffer-only `flush`, which left acknowledged writes in the page cache.
///
/// An append that fails leaves the file as it was: the caller applies
/// nothing to the index, so nothing of it may replay at the next load, and
/// no fragment of it may sit in front of the next entry.
///
/// What an earlier append could not take back is removed first
/// (`WalTail::restore`), before the open looks at the file: the open may
/// replace a WAL of a stale generation by a header ([`reset_wal`]), and a
/// length remembered for the file it replaced means nothing in the new one.
///
/// The framing's `Error::Index` becomes this module's `SparseIndexError`,
/// its message kept: it names what failed — the flush, the fsync, or a
/// file that refuses appends.
fn append_through(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    write: impl FnOnce(&mut BufWriter<std::fs::File>) -> Result<()>,
) -> Result<u64> {
    tail.restore(wal_path, APPEND_CTX).map_err(sparse_error)?;
    let writer = open_wal_writer(tail, wal_path)?;
    tail.append(writer, wal_path, APPEND_CTX, write)
        .map_err(sparse_error)
}

/// The appends one batch makes to the sparse WALs of several indexes, kept
/// so that a batch one of them refuses can be taken back off the others
/// ([`Self::all_or_none`]): the batch's caller applies nothing after an
/// error, and an entry left in one WAL would be replayed by the next load
/// into one index of the batch.
///
/// The batch holds the append lock of those files from its first append to
/// its take-back, so no other append can land behind one of its own in
/// between and be cut off with it.
pub(crate) struct BatchAppends<'a> {
    /// The append lock of the batch's files, held.
    tail: WalTail<'a>,
    /// Each file the batch appended to, with where its first append began.
    began: Vec<(std::path::PathBuf, u64)>,
}

impl<'a> BatchAppends<'a> {
    /// A batch that appends through `tail`.
    pub(crate) const fn through(tail: WalTail<'a>) -> Self {
        Self {
            tail,
            began: Vec::new(),
        }
    }

    /// Runs `appends`; when it fails, takes back off every file what the
    /// batch appended to it before the failure, and returns the error.
    ///
    /// # Errors
    ///
    /// The error of `appends`.
    pub(crate) fn all_or_none(
        mut self,
        appends: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let done = appends(&mut self);
        if done.is_err() {
            for (wal_path, start) in self.began.iter().rev() {
                self.tail.take_back(wal_path, *start, APPEND_CTX);
            }
        }
        done
    }

    /// Appends upserts to the WAL at `wal_path`, as
    /// [`wal_append_upsert_batch`] does.
    ///
    /// # Errors
    ///
    /// As [`wal_append_upsert_batch`].
    pub(crate) fn upserts(
        &mut self,
        wal_path: &Path,
        entries: &[(u64, &SparseVector)],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let start = append_through(&mut self.tail, wal_path, |w| write_upserts(w, entries))?;
        self.began_at(wal_path, start);
        Ok(())
    }

    /// Appends deletes to the WAL at `wal_path`, as
    /// [`wal_append_delete_batch`] does.
    ///
    /// # Errors
    ///
    /// As [`wal_append_delete_batch`].
    pub(crate) fn deletes(&mut self, wal_path: &Path, ids: &[u64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let start = append_through(&mut self.tail, wal_path, |w| write_deletes(w, ids))?;
        self.began_at(wal_path, start);
        Ok(())
    }

    /// Records where the batch's first append to `wal_path` began.
    fn began_at(&mut self, wal_path: &Path, start: u64) {
        if !self.began.iter().any(|(known, _)| known == wal_path) {
            self.began.push((wal_path.to_path_buf(), start));
        }
    }
}

/// A framing error as this module reports it.
fn sparse_error(error: Error) -> Error {
    match error {
        Error::Index(message) => Error::SparseIndexError(message),
        other => other,
    }
}

/// The count of pairs an upsert entry declares, `nnz` of them: a `u32`.
///
/// # Errors
///
/// [`Error::SparseIndexError`] naming the count when no `u32` holds it:
/// cast, it would wrap, and the entry would declare fewer pairs than it
/// writes.
fn upsert_nnz(nnz: usize) -> Result<u32> {
    u32::try_from(nnz).map_err(|_| entry_too_large(nnz))
}

/// Computes the total byte length of an upsert WAL entry using checked arithmetic.
fn compute_upsert_entry_len(nnz: u32) -> Result<u32> {
    nnz.checked_mul(8)
        .and_then(|pairs_len| {
            1u32.checked_add(8)
                .and_then(|h| h.checked_add(4))
                .and_then(|h| h.checked_add(pairs_len))
        })
        .ok_or_else(|| entry_too_large(nnz))
}

/// The refusal of an upsert entry of `nnz` pairs whose length no `u32`
/// length prefix holds.
fn entry_too_large(nnz: impl std::fmt::Display) -> Error {
    Error::SparseIndexError(format!(
        "WAL entry too large: nnz={nnz} would overflow u32 length prefix"
    ))
}

/// Opens a WAL file for appending with buffered I/O. A file this creates
/// is in its directory, durably, before the open returns
/// (`WalTail::open_for_append`).
fn open_wal_writer(tail: &mut WalTail<'_>, wal_path: &Path) -> Result<BufWriter<std::fs::File>> {
    if let Some((generation, base)) = committed_generation_for_wal(wal_path)? {
        align_wal_generation(tail, wal_path, generation, base)?;
    }
    let file = tail
        .open_for_append(wal_path, APPEND_CTX)
        .map_err(|e| Error::SparseIndexError(format!("WAL open failed: {e}")))?;
    Ok(BufWriter::new(file))
}

/// Prevents post-compaction writes from extending a stale WAL generation:
/// one the published snapshot neither names nor replays from its `base` —
/// a WAL still of the generation a compaction copied the index at, which
/// the flush rewrites once its snapshot is published, takes appends: they
/// are replayed from the base (`wal_replay_for_generation`).
fn align_wal_generation(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    expected: u64,
    base: Option<WalBase>,
) -> Result<()> {
    let current = read_wal_generation(wal_path)?;
    let behind_base = base.is_some_and(|base| base.generation == current);
    if current != Some(expected) && !behind_base {
        reset_wal(tail, wal_path, expected)?;
    }
    Ok(())
}

pub(super) fn read_wal_generation(wal_path: &Path) -> Result<Option<u64>> {
    let file = match std::fs::File::open(wal_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::SparseIndexError(format!(
                "WAL generation read open failed: {error}"
            )))
        }
    };
    let mut bytes = Vec::with_capacity(WAL_HEADER_LEN);
    file.take(WAL_HEADER_LEN as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::SparseIndexError(format!("WAL generation read failed: {error}")))?;
    Ok(read_wal_header(&bytes)?.map(|(generation, _)| generation))
}

/// Writes bytes to a WAL writer, mapping I/O errors to `SparseIndexError`.
fn wal_write(w: &mut BufWriter<std::fs::File>, bytes: &[u8]) -> Result<()> {
    w.write_all(bytes)
        .map_err(|e| Error::SparseIndexError(format!("WAL write failed: {e}")))
}

/// Appends a delete entry to the sparse WAL.
///
/// # Errors
///
/// Returns an error if the WAL file cannot be opened or written.
pub fn wal_append_delete(wal_path: &Path, point_id: u64) -> Result<()> {
    wal_append_delete_batch(wal_path, &[point_id])
}

// ---------------------------------------------------------------------------
// WAL replay
// ---------------------------------------------------------------------------

/// Replays a sparse WAL into the given index. Returns the number of entries replayed.
///
/// The replay reads the file by the rule of every WAL of a collection
/// (`wal_framing::replay_frames`): it stops at a torn tail — an entry cut
/// short at the end of the file, or one that is no entry whose bytes are
/// zeros from some offset to the end — and the file is cut there, the bytes cut
/// kept beside it in `<file name>.unreadable-<ms>`: an append made after
/// this is not written behind them.
///
/// # Errors
///
/// Returns an error if the WAL file cannot be read, or holds a whole entry
/// that is no entry (named by file and offset, nothing changed).
pub fn wal_replay(wal_path: &Path, index: &SparseInvertedIndex) -> Result<u64> {
    Ok(wal_replay_in(
        &mut appender_of(wal_path).lock(),
        wal_path,
        index,
    )?)
}

/// [`wal_replay`] under the append lock the caller holds, its failure told
/// apart as a load needs it (`load_fault`).
fn wal_replay_in(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    index: &SparseInvertedIndex,
) -> std::result::Result<u64, LoadFault> {
    let data = read_wal_file(wal_path)?;
    let Some(data) = data else {
        return Ok(0);
    };
    let start = read_wal_header(&data)?.map_or(0, |(_, offset)| offset);
    replay_and_cut(tail, wal_path, &data, start, index)
}

/// Replays the WAL at `wal_path` over `index`, loaded from the snapshot
/// of `expected_generation` (`None`: no snapshot) that holds the entries up
/// to `base`: a WAL of that generation from its header on, one still of
/// the generation of `base` from its offset on, any other not at all — the
/// snapshot holds every entry it has.
pub(super) fn wal_replay_for_generation(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    index: &SparseInvertedIndex,
    expected_generation: Option<u64>,
    base: Option<WalBase>,
) -> std::result::Result<u64, LoadFault> {
    let Some(data) = read_wal_file(wal_path)? else {
        return Ok(0);
    };
    let header = read_wal_header(&data)?;
    match replay_start(header, expected_generation, base, data.len())? {
        Some(start) => replay_and_cut(tail, wal_path, &data, start, index),
        None => Ok(0),
    }
}

/// Where the replay of a WAL of `len` bytes whose header is `header`
/// starts, over the snapshot of `expected_generation` (`None`: no
/// snapshot) that holds the entries up to `base`
/// ([`wal_replay_for_generation`]); `None` when the snapshot holds every
/// entry the WAL has.
///
/// # Errors
///
/// [`LoadFault::Missing`] when the WAL has a header and there is no
/// snapshot: it was written beside a manifest that is not there.
fn replay_start(
    header: Option<(u64, usize)>,
    expected_generation: Option<u64>,
    base: Option<WalBase>,
    len: usize,
) -> std::result::Result<Option<usize>, LoadFault> {
    let Some(expected) = expected_generation else {
        if header.is_some() {
            // The WAL was written beside a snapshot whose manifest is not
            // there: a file is missing, the others may be a whole index.
            return Err(LoadFault::Missing(Error::SparseIndexError(
                "sparse WAL has a generation header but no snapshot manifest".to_string(),
            )));
        }
        return Ok(Some(0));
    };
    Ok(match (header, base) {
        (Some((generation, offset)), _) if generation == expected => Some(offset),
        (header, Some(base)) if base.generation == header.map(|(generation, _)| generation) => {
            Some(usize::try_from(base.offset).map_or(len, |o| o.min(len)))
        }
        _ => None,
    })
}

/// Replays `data`, the bytes of the WAL at `wal_path`, from `start`, and
/// cuts the file where the replay stopped, keeping what it cuts
/// (`wal_framing::truncate_torn_tail`): the next append would otherwise be
/// written behind bytes no replay reads past. `tail` then holds nothing of
/// the file: it ends where its readable entries do.
fn replay_and_cut(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    data: &[u8],
    start: usize,
    index: &SparseInvertedIndex,
) -> std::result::Result<u64, LoadFault> {
    // An entry that is whole by its frame and does not decode is not a torn
    // tail: the bytes are there, and they are not this index's. The index
    // is undecodable, and moved aside whole (STORAGE_FORMAT).
    let read = with_true_lengths(data, start);
    let replayed =
        wal_framing::replay_frames(&read, start, APPEND_CTX, |body| apply_entry(body, index))
            .map_err(|corrupt| {
                LoadFault::Undecodable(Error::SparseIndexError(
                    corrupt.describe(APPEND_CTX, wal_path),
                ))
            })?;
    wal_framing::truncate_torn_tail(wal_path, replayed.good_len, data, APPEND_CTX)
        .map_err(|error| LoadFault::Failed(sparse_error(error)))?;
    tail.emptied(wal_path);
    Ok(replayed.entries)
}

/// Replaces the WAL at `wal_path` by one that holds only the header of
/// `generation`: written beside it, renamed over it, the directory synced.
///
/// A reset that fails may have failed before the rename — the old file is
/// there, untouched — or after it, at the directory sync: the new file is
/// in place and its name may not be on disk, so an entry fsynced into it
/// could be lost with it by a power cut, and the old file — of a
/// generation the snapshot has left behind — found in its place. A failed
/// reset cannot tell the two cases apart, so `tail` remembers the
/// directory as not synced either way (`WalTail::directory_not_synced`):
/// the next append syncs it before it is acknowledged, and is refused
/// while it cannot.
///
/// A file that was replaced holds nothing a failed append left, and its
/// name is on disk: nothing remembered of the file it was holds of it
/// (`WalTail::replaced`).
pub(super) fn reset_wal(tail: &mut WalTail<'_>, wal_path: &Path, generation: u64) -> Result<()> {
    if let Err(error) = atomic_write(wal_path, &wal_header(generation)) {
        tail.directory_not_synced(wal_path);
        return Err(Error::SparseIndexError(format!(
            "sparse WAL durable reset: {error}"
        )));
    }
    tail.replaced(wal_path);
    Ok(())
}

/// Whether the WAL at `wal_path` holds an entry: more than the header a
/// compaction leaves in it. A file that cannot be read is taken to hold
/// one — the compaction it asks for reads it properly.
pub(super) fn holds_an_entry(wal_path: &Path) -> bool {
    let Ok(len) = std::fs::metadata(wal_path).map(|m| m.len()) else {
        return false;
    };
    match read_wal_generation(wal_path) {
        Ok(Some(_)) => len > WAL_HEADER_LEN as u64,
        Ok(None) => len > 0,
        Err(_) => true,
    }
}

pub(super) fn sync_wal(wal_path: &Path) -> Result<()> {
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(wal_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(Error::SparseIndexError(format!(
                "compact WAL sync open: {error}"
            )))
        }
    };
    file.sync_all()
        .and_then(|()| sync_parent_directory(wal_path))
        .map_err(|error| Error::SparseIndexError(format!("compact WAL sync: {error}")))
}

pub(super) fn wal_header(generation: u64) -> [u8; WAL_HEADER_LEN] {
    let mut header = [0_u8; WAL_HEADER_LEN];
    header[..4].copy_from_slice(&WAL_HEADER_MAGIC);
    header[4] = WAL_HEADER_VERSION;
    header[5..].copy_from_slice(&generation.to_le_bytes());
    header
}

fn read_wal_header(data: &[u8]) -> std::result::Result<Option<(u64, usize)>, LoadFault> {
    if !data.starts_with(&WAL_HEADER_MAGIC) {
        return Ok(None);
    }
    if data.len() < WAL_HEADER_LEN {
        return Err(LoadFault::undecodable(
            "sparse WAL generation header",
            "truncated",
        ));
    }
    if data[4] != WAL_HEADER_VERSION {
        return Err(LoadFault::unsupported("sparse WAL header version", data[4]));
    }
    let generation =
        read_le_u64(data, 5, "sparse WAL generation bytes").map_err(LoadFault::Undecodable)?;
    if generation == 0 {
        return Err(LoadFault::undecodable(
            "sparse WAL generation",
            "must be non-zero",
        ));
    }
    Ok(Some((generation, WAL_HEADER_LEN)))
}

/// Reads the WAL file, returning `None` for missing files.
fn read_wal_file(wal_path: &Path) -> std::result::Result<Option<Vec<u8>>, LoadFault> {
    match std::fs::read(wal_path) {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(LoadFault::io("WAL", wal_path, &e)),
    }
}

/// Applies a whole entry body — its opcode, then what the opcode carries —
/// to `index`, or says why it is no entry.
fn apply_entry(body: &[u8], index: &SparseInvertedIndex) -> std::result::Result<(), String> {
    let Some((&op, rest)) = body.split_first() else {
        return Err("an empty body".to_owned());
    };
    match op {
        WAL_OP_UPSERT => {
            let (point_id, vector) = decode_upsert(rest)?;
            index.insert(point_id, &vector);
        }
        WAL_OP_DELETE => {
            index.delete(wal_framing::id_entry(rest)?);
        }
        unknown => return Err(format!("unknown opcode 0x{unknown:02x}")),
    }
    Ok(())
}

/// The `(point_id, vector)` an upsert entry carries after its opcode: the
/// id, the count of pairs, then exactly that many (`u32` term, `f32`
/// weight) pairs.
fn decode_upsert(rest: &[u8]) -> std::result::Result<(u64, SparseVector), String> {
    let short = || {
        format!(
            "an upsert entry of {} bytes, short of its header",
            rest.len() + 1
        )
    };
    let (id, rest) = rest.split_first_chunk::<8>().ok_or_else(short)?;
    let (nnz, pairs) = rest.split_first_chunk::<4>().ok_or_else(short)?;
    let nnz = u32::from_le_bytes(*nnz);
    // Compared in u64, so an untrusted count cannot wrap.
    if u64::from(nnz) * 8 != pairs.len() as u64 {
        return Err(format!(
            "an upsert entry declaring {nnz} pairs and holding {} bytes of them",
            pairs.len()
        ));
    }
    let (pairs, _) = pairs.as_chunks::<8>();
    let pairs = pairs
        .iter()
        .map(|&[t0, t1, t2, t3, w0, w1, w2, w3]| {
            (
                u32::from_le_bytes([t0, t1, t2, t3]),
                f32::from_le_bytes([w0, w1, w2, w3]),
            )
        })
        .collect();
    Ok((u64::from_le_bytes(*id), SparseVector::new(pairs)))
}

#[cfg(test)]
#[path = "persistence_wal_tests.rs"]
mod persistence_wal_tests;
