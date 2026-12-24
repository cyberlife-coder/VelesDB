//! BM25 index WAL: append + replay for incremental persistence.
//!
//! The WAL captures `add_document` / `remove_document` mutations applied
//! after the most recent snapshot. An open takes from it the ids it names,
//! and nothing else: what text an id has, or that it has none, comes from
//! the payload store alone (`collection/core/bm25_coverage.rs`). A refused
//! append fails no write, so the WAL can lack the newest text of an id, and
//! hold an older one than the snapshot an interrupted flush left. After a
//! successful `save_snapshot`, the WAL is truncated via [`wal_truncate`], so
//! the next open finds no id in it.
//!
//! ## On-disk entry layout (length-prefixed, little-endian)
//!
//! ```text
//! Add:    [u32 body_len | 1<<31][u8 0x01][u64 point_id][u32 text_len][text bytes][u32 crc32]
//! Remove: [u32 body_len | 1<<31][u8 0x02][u64 point_id][u32 crc32]
//! ```
//!
//! `body_len` is the byte count of the body, between the prefix and the
//! CRC; the CRC covers the prefix and the body (`wal_framing::frame`). A
//! frame without the high bit is one an earlier version wrote, without a
//! CRC, and is read as it was.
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
//! (`wal_framing::replay_frames`): the torn tail a crash during an append
//! leaves is taken out of the file once it is kept in
//! `bm25.wal.unreadable-<ms>` (`WalTail::keep_what_was_read`), so that the
//! next append is not written behind bytes no replay reads.
//!
//! A torn entry 8.2.0 left with others behind it makes the whole WAL
//! untrusted: a text can hold the bytes of an entry of this WAL, so where
//! the next one starts cannot be told for sure. So does a whole frame with a
//! CRC that is no entry. The WAL is the only copy of nothing: the file is
//! set aside whole and the index rebuilt from the payloads
//! ([`Replay::Untrusted`]).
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
use crate::index::wal_appender::WalTail;
use crate::index::wal_framing::{self, Replayed, WalEntries};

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

/// The body of an `Add` entry: op byte, `point_id`, `text_len`, text.
fn add_entry_body(id: u64, text_bytes: &[u8]) -> Result<Vec<u8>> {
    let text_len = encode_text_len(text_bytes)?;
    let mut body = Vec::with_capacity(add_entry_body_len(text_len)? as usize);
    body.push(WAL_OP_ADD);
    body.extend_from_slice(&id.to_le_bytes());
    body.extend_from_slice(&text_len.to_le_bytes());
    body.extend_from_slice(text_bytes);
    Ok(body)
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
/// Each entry is written with exactly the frame the single-document path
/// produces (`wal_framing::frame`), so the bytes are byte-for-byte what N
/// sequential appends would have written. Only the number of syscalls
/// differs.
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
    let body = match op {
        WalOp::Add { id, text } => add_entry_body(id, text.as_bytes())?,
        WalOp::Remove { id } => {
            let mut body = Vec::with_capacity(REMOVE_ENTRY_HEADER);
            body.push(WAL_OP_REMOVE);
            body.extend_from_slice(&id.to_le_bytes());
            body
        }
    };
    let framed = wal_framing::frame(&body).map_err(|why| Error::Index(format!("{CTX}: {why}")))?;
    wal_framing::wal_write(w, &framed, CTX)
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

/// What a replay of the BM25 WAL gave.
#[must_use = "an untrusted WAL leaves the index to rebuild"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Replay {
    /// The ids the WAL's entries name, one for each entry: their text, or
    /// that they have none, is the payload store's to say.
    Named(Vec<u64>),
    /// The WAL cannot be read to its end (module documentation): it was set
    /// aside whole.
    Untrusted,
}

/// Replays the BM25 WAL. A WAL that is not there has no entries.
///
/// The replay reads the file by the rule of every WAL of a collection
/// ([`wal_framing::replay_frames`]), and takes out of it, kept beside it,
/// what is not to be read again (`WalTail::keep_what_was_read`): an append
/// made after this open is not written behind it.
///
/// # Errors
///
/// Returns [`Error::Index`] if the WAL file exists but cannot be read, or if
/// what is taken out could not be kept.
pub(crate) fn wal_replay(tail: &mut WalTail<'_>, wal_path: &Path) -> Result<Replay> {
    let Some(data) = read_log(wal_path)? else {
        return Ok(Replay::Named(Vec::new()));
    };
    let mut named = NamedIds(Vec::new());
    let why = match wal_framing::replay_frames(&data, 0, CTX, &mut named) {
        Ok(replayed) if replayed.read_up_to_a_tail(&data) => {
            tail.keep_what_was_read(wal_path, &data, &replayed, CTX)?;
            return Ok(Replay::Named(named.0));
        }
        Ok(_) => "an entry an earlier version left torn has others behind it".to_owned(),
        Err(corrupt) => format!("at offset {}, {}", corrupt.offset, corrupt.why),
    };
    tracing::warn!(
        "{CTX} {}: {why}; it is set aside whole, and the index rebuilt from the payloads",
        wal_path.display()
    );
    tail.keep_what_was_read(wal_path, &data, &Replayed::nothing_of(&data), CTX)?;
    Ok(Replay::Untrusted)
}

/// The bytes of the WAL, `None` when it is not there.
fn read_log(wal_path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(wal_path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Index(format!("BM25 WAL read: {e}"))),
    }
}

/// The ids the entries of a BM25 WAL name.
struct NamedIds(Vec<u64>);

impl WalEntries for NamedIds {
    /// Whether it adds a text, and the id.
    type Entry<'a> = (bool, u64);

    fn may_be(len: usize, bytes: &[u8]) -> bool {
        match (bytes.first(), bytes.first_chunk::<ADD_ENTRY_HEADER>()) {
            (None, _) => true,
            (Some(&WAL_OP_ADD), None) => len >= ADD_ENTRY_HEADER,
            (Some(&WAL_OP_ADD), Some(&[.., t0, t1, t2, t3])) => {
                let text = u32::from_le_bytes([t0, t1, t2, t3]);
                len as u64 == ADD_ENTRY_HEADER as u64 + u64::from(text)
            }
            (Some(&op), _) => op == WAL_OP_REMOVE && wal_framing::id_entry_len(len),
        }
    }

    fn decode(body: &[u8]) -> std::result::Result<(bool, u64), String> {
        let Some((&op, rest)) = body.split_first() else {
            return Err("an empty body".to_owned());
        };
        match op {
            WAL_OP_ADD => decode_add(rest).map(|id| (true, id)),
            WAL_OP_REMOVE => wal_framing::id_entry(rest).map(|id| (false, id)),
            unknown => Err(format!("unknown opcode 0x{unknown:02x}")),
        }
    }

    fn stands_out(&(adds, _): &(bool, u64)) -> bool {
        adds
    }

    fn apply(&mut self, (_, id): (bool, u64)) {
        self.0.push(id);
    }
}

/// The id of an add entry, `rest` what it carries after its opcode: the id,
/// the text's length, then exactly that many bytes of UTF-8.
fn decode_add(rest: &[u8]) -> std::result::Result<u64, String> {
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
    std::str::from_utf8(text).map_err(|e| format!("an add entry whose text is not UTF-8: {e}"))?;
    Ok(id)
}
