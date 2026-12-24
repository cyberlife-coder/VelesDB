//! File-backed [`WalCursor`] over the existing append-only WAL framing.
//!
//! [`LogWalCursor`] is a concrete, read-only cursor that reads the same
//! `payloads.log` marker/CRC framing written by
//! [`LogPayloadStorage`](super::log_payload::LogPayloadStorage). It walks the
//! log forward, yielding one [`WalRecord`] per framed entry, so a replication
//! consumer can identify a stable position and stream entries from it
//! (Requirement 6.2).
//!
//! # On-disk format
//!
//! This is a pure read API over the existing framing (see `wal_entry` and
//! `log_payload_io`). It writes nothing and introduces no on-disk change;
//! legacy (no-CRC) and current (CRC) frames are both read (Requirement 6.4). A
//! torn tail — a final frame truncated by a crash mid-append — is skipped and
//! never yielded, matching the sequential replay policy in `wal_entry`.
//!
//! # Boundary
//!
//! Core exposes this; premium consumes it. Core never depends on premium
//! (Requirement 6.5). Consumer low-watermark retention is delegated to an
//! embedded [`WalWatermarkRegistry`].

use super::log_payload_io::{
    CRC_DELETE_MARKER, CRC_STORE_MARKER, LEGACY_DELETE_MARKER, LEGACY_STORE_MARKER,
};
use super::presence::{len_of, read_or_end};
use super::wal_cursor::{WalConsumerId, WalCursor, WalPosition, WalRecord, WalWatermarkRegistry};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Framed body length (excluding the 1-byte marker) of a legacy delete record:
/// `id(8)`.
const DELETE_LEGACY_BODY: u64 = 8;
/// Framed body length (excluding the 1-byte marker) of a CRC delete record:
/// `id(8) + crc(4)`.
const DELETE_CRC_BODY: u64 = 8 + 4;

/// A concrete, file-backed [`WalCursor`] over a collection's `payloads.log`.
///
/// Reads the existing marker/CRC framing forward from a stable
/// [`WalPosition`]. The cursor holds only the path to the log and in-memory
/// consumer-watermark state; it opens the file per read so it always observes
/// the current durable tail.
#[derive(Debug)]
pub struct LogWalCursor {
    /// Path to the append-only `payloads.log` WAL file.
    log_path: PathBuf,
    /// In-memory low-watermark registration state (Requirement 6.3).
    registry: WalWatermarkRegistry,
}

impl LogWalCursor {
    /// Creates a cursor over the `payloads.log` inside `dir`.
    ///
    /// `dir` is the storage directory used by
    /// [`LogPayloadStorage`](super::log_payload::LogPayloadStorage); the cursor
    /// reads the `payloads.log` file within it.
    #[must_use]
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            log_path: dir.as_ref().join("payloads.log"),
            registry: WalWatermarkRegistry::new(),
        }
    }

    /// The current durable WAL length in bytes (0 if the file is absent).
    ///
    /// # Errors
    ///
    /// The I/O error of a file that cannot be looked at.
    fn durable_len(&self) -> std::io::Result<u64> {
        Ok(len_of(&self.log_path)?.unwrap_or(0))
    }

    /// The minimum retained low-watermark across all registered consumers, or
    /// `None` when no consumer is registered (no retention hold).
    #[must_use]
    pub fn min_watermark(&self) -> Option<WalPosition> {
        self.registry.min_watermark()
    }
}

impl WalCursor for LogWalCursor {
    fn read_from(&self, from: WalPosition, max: usize) -> crate::Result<Vec<WalRecord>> {
        if max == 0 {
            return Ok(Vec::new());
        }
        let durable_len = self.durable_len()?;
        if from.offset() >= durable_len {
            return Ok(Vec::new());
        }
        read_frames(File::open(&self.log_path)?, from.offset(), max, durable_len)
    }

    fn tail_position(&self) -> WalPosition {
        // Infallible by its trait: a consumer that starts at 0 reads more, not
        // less, and its first read returns the error.
        WalPosition::new(self.durable_len().unwrap_or(0))
    }

    fn register_consumer(&self) -> WalConsumerId {
        self.registry.register()
    }

    fn deregister_consumer(&self, consumer: WalConsumerId) {
        self.registry.deregister(consumer);
    }

    fn advance_low_watermark(&self, consumer: WalConsumerId, up_to: WalPosition) {
        self.registry.advance(consumer, up_to);
    }
}

/// Reads up to `max` framed records from `pos` on, and stops cleanly at a torn
/// tail or an unknown marker.
fn read_frames(
    mut file: File,
    mut pos: u64,
    max: usize,
    durable_len: u64,
) -> crate::Result<Vec<WalRecord>> {
    let mut out = Vec::new();
    while out.len() < max && pos < durable_len {
        let Some(record) = read_one_frame(&mut file, pos, durable_len)? else {
            break;
        };
        pos = record.next.offset();
        out.push(record);
    }
    Ok(out)
}

/// Reads one framed record starting at `pos`.
///
/// Returns `Ok(None)` for a torn tail (a frame extending past `durable_len`),
/// EOF, or an unknown marker — the caller stops cleanly. Otherwise returns the
/// record with its raw framed bytes, its `position`, and the `next` cursor.
fn read_one_frame(file: &mut File, pos: u64, durable_len: u64) -> io::Result<Option<WalRecord>> {
    file.seek(SeekFrom::Start(pos))?;
    let mut marker = [0u8; 1];
    if !read_or_end(file, &mut marker)? {
        return Ok(None);
    }
    let Some(body_len) = frame_body_len(file, marker[0])? else {
        return Ok(None);
    };
    let total = 1 + body_len;
    if pos.saturating_add(total) > durable_len {
        return Ok(None); // torn tail
    }
    let bytes = read_frame_bytes(file, pos, total)?;
    Ok(Some(WalRecord {
        position: WalPosition::new(pos),
        next: WalPosition::new(pos + total),
        bytes,
    }))
}

/// Computes the framed body length (bytes after the 1-byte marker) for the
/// given marker, reading the length field for store records. The file cursor
/// is positioned immediately after the marker. Returns `None` for an unknown
/// marker or a header truncated by a torn tail.
fn frame_body_len(file: &mut File, marker: u8) -> io::Result<Option<u64>> {
    Ok(match marker {
        LEGACY_STORE_MARKER => store_body_len(file, false)?,
        CRC_STORE_MARKER => store_body_len(file, true)?,
        LEGACY_DELETE_MARKER => Some(DELETE_LEGACY_BODY),
        CRC_DELETE_MARKER => Some(DELETE_CRC_BODY),
        _ => None,
    })
}

/// Reads a store record's body length: `id(8) + len(4) + payload(len)` plus a
/// trailing `crc(4)` when `has_crc`. The cursor is positioned right after the
/// marker. Returns `None` if the header is truncated (torn tail).
fn store_body_len(file: &mut File, has_crc: bool) -> io::Result<Option<u64>> {
    let mut id_bytes = [0u8; 8];
    if !read_or_end(file, &mut id_bytes)? {
        return Ok(None);
    }
    let mut len_bytes = [0u8; 4];
    if !read_or_end(file, &mut len_bytes)? {
        return Ok(None);
    }
    let payload_len = u64::from(u32::from_le_bytes(len_bytes));
    let crc_len = if has_crc { 4 } else { 0 };
    Ok(Some(8 + 4 + payload_len + crc_len))
}

/// Reads exactly `total` bytes of a framed record starting at `pos`.
fn read_frame_bytes(file: &mut File, pos: u64, total: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(pos))?;
    let cap = usize::try_from(total)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "WAL frame too large"))?;
    let mut bytes = vec![0u8; cap];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}
