//! BM25 index WAL: append + replay for incremental persistence.
//!
//! The WAL captures `add_document` / `remove_document` mutations applied
//! after the most recent snapshot. On collection open, the snapshot is
//! loaded first and the WAL is replayed on top to bring the index
//! up-to-date. After a successful `save_snapshot`, the WAL must be
//! truncated via [`wal_truncate`] so the next open replays zero entries.
//!
//! ## On-disk entry layout (length-prefixed, little-endian)
//!
//! ```text
//! Add:    [u32 body_len][u8 0x01][u64 point_id][u32 text_len][text bytes]
//! Remove: [u32 body_len][u8 0x02][u64 point_id]
//! ```
//!
//! `body_len` is the byte count *after* the prefix.
//!
//! ## One append at a time, and all of it or none
//!
//! Every function here that touches the file takes the WAL's append lock,
//! held (`WalTail`, `index/wal_appender.rs`): an append that fails — at
//! the write, the flush or the fsync — is cut back off the file before
//! its error is returned (`WalTail::append`).
//!
//! ## What an open cannot read
//!
//! A replay reads the file by the rule of every WAL of a collection
//! (`wal_framing::replay_frames`). It stops at the torn tail a crash during
//! an append leaves — an entry cut short at the end of the file, or one
//! that is no entry whose bytes are zeros from some offset to the end. The open
//! cuts the file there, so that the next append is not written behind
//! bytes no replay reads past, and the bytes it cuts are first kept in
//! `bm25.wal.unreadable-<ms>` (`wal_framing::truncate_torn_tail`). A whole
//! entry that is no entry fails the open, naming the file and the offset,
//! with nothing changed.
//!
//! ## Crash-safety ordering
//!
//! Callers MUST invoke `wal_append_*` BEFORE applying the corresponding
//! in-memory mutation. If the process crashes between the two, replay
//! reconstructs the mutation on next open. The WAL is fsynced on every
//! append so that a power-cut after append but before any subsequent
//! write still replays the entry correctly.
//!
//! All functions here are gated behind `#[cfg(feature = "persistence")]`.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::index::bm25::Bm25Index;
use crate::index::wal_appender::WalTail;
use crate::index::wal_framing;

/// Error-message context prefix for the shared framing helpers.
pub(crate) const CTX: &str = "BM25 WAL";

const WAL_OP_ADD: u8 = 0x01;
const WAL_OP_REMOVE: u8 = 0x02;

/// WAL filename under a collection directory.
const BM25_WAL_FILENAME: &str = "bm25.wal";

/// Header sizes used to validate truncated entries during replay.
const ADD_ENTRY_HEADER: usize = 1 + 8 + 4; // op + point_id + text_len
const REMOVE_ENTRY_HEADER: usize = 1 + 8; // op + point_id

/// Returns the absolute path to the BM25 WAL file under `dir`.
#[must_use]
pub(crate) fn wal_path_for_bm25(dir: &Path) -> PathBuf {
    dir.join(BM25_WAL_FILENAME)
}

// ---------------------------------------------------------------------------
// Append operations (hot path — keep `#[inline]`)
// ---------------------------------------------------------------------------

/// Appends an `add_document(id, text)` mutation to the BM25 WAL.
///
/// Callers MUST invoke this BEFORE applying the mutation in-memory so
/// that a crash between WAL append and in-memory apply replays the
/// mutation on next open (WAL-before-apply crash-safety ordering).
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file cannot be opened or
/// written, or if the text is too large to encode in a `u32`-prefixed
/// entry.
#[inline]
#[cfg(test)] // Production paths batch through `wal_append_batch`; the
             // single-frame writer remains as the replay tests' reference encoder.
pub(crate) fn wal_append_add_document(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    id: u64,
    text: &str,
) -> Result<()> {
    wal_append_batch(tail, wal_path, &[WalOp::Add { id, text }])
}

/// Validates that `text_bytes.len()` fits in a `u32` and returns the cast.
///
/// Extracted from `wal_append_add_document` to keep its CC under the
/// Codacy limit (#389).
#[inline]
fn encode_text_len(text_bytes: &[u8]) -> Result<u32> {
    u32::try_from(text_bytes.len()).map_err(|_| {
        Error::Index(format!(
            "BM25 WAL: text too large ({} bytes) to encode",
            text_bytes.len()
        ))
    })
}

/// Computes the `u32` body length for an `Add` entry = `op(1)` +
/// `point_id(8)` + `text_len(4)` + `text_bytes`. Fails if the sum
/// overflows `u32`.
#[inline]
fn add_entry_body_len(text_len: u32) -> Result<u32> {
    let header = u32::try_from(ADD_ENTRY_HEADER)
        .map_err(|_| Error::Index("BM25 WAL: add header too large".to_string()))?;
    header.checked_add(text_len).ok_or_else(|| {
        Error::Index(format!(
            "BM25 WAL: entry too large (text_len={text_len}) to fit in u32 prefix"
        ))
    })
}

/// Writes the body of an `Add` entry (op byte + `point_id` + `text_len`
/// + text) into an already-prefixed WAL writer.
#[inline]
fn write_add_entry_body(
    w: &mut std::io::BufWriter<std::fs::File>,
    id: u64,
    text_len: u32,
    text_bytes: &[u8],
) -> Result<()> {
    wal_framing::wal_write(w, &[WAL_OP_ADD], CTX)?;
    wal_framing::wal_write(w, &id.to_le_bytes(), CTX)?;
    wal_framing::wal_write(w, &text_len.to_le_bytes(), CTX)?;
    wal_framing::wal_write(w, text_bytes, CTX)
}

/// One BM25 mutation, as a batch carries it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum WalOp<'a> {
    /// Index `text` under `id`.
    Add {
        /// Point the text belongs to.
        id: u64,
        /// Text to index. An empty text is not a valid batch entry — callers
        /// drop those before building the batch, matching the single-document
        /// path, which does not write a WAL entry for empty text either.
        text: &'a str,
    },
    /// Drop `id` from the index.
    Remove {
        /// Point to drop.
        id: u64,
    },
}

/// Appends a whole batch of mutations to the BM25 WAL under ONE fsync.
///
/// This is the batched counterpart of `wal_append_add_document` /
/// `wal_append_remove_document`, and it exists because calling those in a
/// loop is what made bulk insertion cost one `open` + one `fsync` PER DOCUMENT
/// (#1797): a batch of N text-bearing points paid N durability barriers where
/// one is enough.
///
/// The on-disk format is untouched. Each entry is written with exactly the same
/// length-prefixed framing the single-document path produces, so the bytes are
/// byte-for-byte what N sequential appends would have written, and
/// [`wal_replay`] needs no change. Only the number of syscalls differs.
///
/// # Durability
///
/// The single `flush` + `sync_all` happens AFTER every frame is written and
/// BEFORE this function returns. Callers must therefore keep the WAL-before-
/// apply ordering at BATCH granularity: write the batch, let this return `Ok`,
/// and only then mutate the in-memory index. An error here means nothing was
/// acknowledged, so nothing may be applied — a partially applied index would be
/// unrecoverable, since a lost WAL entry is not rebuilt when a snapshot exists.
///
/// An empty batch does not touch the WAL at all: no file is created.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL cannot be opened, if any frame cannot be
/// written, or if the final flush/fsync fails.
pub(crate) fn wal_append_batch(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    ops: &[WalOp<'_>],
) -> Result<()> {
    if ops.is_empty() {
        return Ok(());
    }
    tail.append_to(wal_path, CTX, |w| {
        ops.iter().try_for_each(|op| write_op_frame(w, *op))
    })
    .map(|_| ())
}

/// Writes ONE framed entry for `op`, without flushing.
///
/// Extracted from [`wal_append_batch`] to keep its cyclomatic complexity under
/// the repository limit, and because the framing of a single entry is exactly
/// what must stay identical to the single-document path.
fn write_op_frame(w: &mut std::io::BufWriter<std::fs::File>, op: WalOp<'_>) -> Result<()> {
    match op {
        WalOp::Add { id, text } => {
            let text_bytes = text.as_bytes();
            let text_len = encode_text_len(text_bytes)?;
            let body_len = add_entry_body_len(text_len)?;
            wal_framing::wal_write(w, &body_len.to_le_bytes(), CTX)?;
            write_add_entry_body(w, id, text_len, text_bytes)
        }
        WalOp::Remove { id } => {
            let body_len = u32::try_from(REMOVE_ENTRY_HEADER)
                .map_err(|_| Error::Index("BM25 WAL: remove header too large".to_string()))?;
            wal_framing::wal_write(w, &body_len.to_le_bytes(), CTX)?;
            wal_framing::wal_write(w, &[WAL_OP_REMOVE], CTX)?;
            wal_framing::wal_write(w, &id.to_le_bytes(), CTX)
        }
    }
}

/// Appends a `remove_document(id)` mutation to the BM25 WAL.
///
/// Callers MUST invoke this BEFORE applying the mutation in-memory
/// (WAL-before-apply crash-safety ordering).
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file cannot be opened or
/// written.
#[inline]
#[cfg(test)] // See `wal_append_add_document` — reference encoder for tests.
pub(crate) fn wal_append_remove_document(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    id: u64,
) -> Result<()> {
    wal_append_batch(tail, wal_path, &[WalOp::Remove { id }])
}

/// Truncates the BM25 WAL file to zero length.
///
/// Called after a successful `save_snapshot` to guarantee that the next
/// open replays zero WAL entries. A missing WAL file is a no-op.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file exists but cannot be
/// truncated.
pub(crate) fn wal_truncate(tail: &mut WalTail<'_>, wal_path: &Path) -> Result<()> {
    wal_framing::wal_truncate(wal_path, CTX)?;
    tail.emptied(wal_path);
    Ok(())
}

// ---------------------------------------------------------------------------
// Replay
// ---------------------------------------------------------------------------

/// Replays the BM25 WAL against the provided `index`, returning the
/// number of entries applied.
///
/// Missing WAL file returns `Ok(0)`.
///
/// The replay reads the file by the rule of every WAL of a collection
/// ([`wal_framing::replay_frames`]): it stops at a torn tail — an entry cut
/// short at the end of the file, or one that is no entry whose bytes are
/// zeros from some offset to the end, what a crash during an append leaves —
/// and the file is cut there, the bytes cut kept beside it, so that an
/// append made after this open is not written behind them
/// ([`wal_framing::truncate_torn_tail`]).
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file exists but cannot be read, if
/// it holds a whole entry that is no entry — an empty body, an unknown
/// opcode, a body of the wrong length for its opcode, text that is not
/// UTF-8 — naming the file and the offset, with nothing changed, or if the
/// file holds a tail that could not be kept and cut.
pub(crate) fn wal_replay(
    tail: &mut WalTail<'_>,
    wal_path: &Path,
    index: &Bm25Index,
) -> Result<u64> {
    let data = match std::fs::read(wal_path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(Error::Index(format!("BM25 WAL read: {e}"))),
    };
    let replayed = replay_entries(&data, index)
        .map_err(|corrupt| Error::Index(corrupt.describe(CTX, wal_path)))?;
    wal_framing::truncate_torn_tail(wal_path, replayed.good_len, &data, CTX)?;
    tail.emptied(wal_path);
    Ok(replayed.entries)
}

/// Applies every entry of `data` up to a torn tail, by the rule of every
/// WAL of a collection ([`wal_framing::replay_frames`]).
fn replay_entries(
    data: &[u8],
    index: &Bm25Index,
) -> std::result::Result<wal_framing::Replayed, wal_framing::NotAnEntry> {
    wal_framing::replay_frames(data, 0, CTX, |body| apply_entry(body, index))
}

/// Applies a whole entry body — its opcode, then what the opcode carries —
/// to `index`, or says why it is no entry.
fn apply_entry(body: &[u8], index: &Bm25Index) -> std::result::Result<(), String> {
    let Some((&op, rest)) = body.split_first() else {
        return Err("an empty body".to_owned());
    };
    match op {
        WAL_OP_ADD => {
            let (id, text) = decode_add(rest)?;
            index.add_document(id, text);
        }
        WAL_OP_REMOVE => {
            index.remove_document(wal_framing::id_entry(rest)?);
        }
        unknown => return Err(format!("unknown opcode 0x{unknown:02x}")),
    }
    Ok(())
}

/// The `(point_id, text)` an add entry carries after its opcode: the id,
/// the text's length, then exactly that many bytes of UTF-8.
fn decode_add(rest: &[u8]) -> std::result::Result<(u64, &str), String> {
    let short = || {
        format!(
            "an add entry of {} bytes, short of its header",
            rest.len() + 1
        )
    };
    let id = rest.get(..8).ok_or_else(short)?;
    let len = rest.get(8..12).ok_or_else(short)?;
    let text = &rest[12..];
    let id = u64::from_le_bytes(id.try_into().map_err(|_| short())?);
    let len = u32::from_le_bytes(len.try_into().map_err(|_| short())?) as usize;
    if text.len() != len {
        return Err(format!(
            "an add entry declaring {len} bytes of text and holding {}",
            text.len()
        ));
    }
    let text = std::str::from_utf8(text)
        .map_err(|e| format!("an add entry whose text is not UTF-8: {e}"))?;
    Ok((id, text))
}
