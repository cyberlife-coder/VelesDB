//! WAL record I/O helpers for log-structured payload storage.
//!
//! Contains WAL format markers, CRC computation, record serialization and the
//! positional reads of a stored payload.
//! Extracted from `log_payload.rs` to keep file NLOC within limits.

use super::append_log::AppendLog;
use super::snapshot::crc32_hash;
use std::fs::File;
use std::io;

// ---------------------------------------------------------------------------
// WAL format markers
// ---------------------------------------------------------------------------

/// Legacy WAL store marker (no CRC).
pub(super) const LEGACY_STORE_MARKER: u8 = 1;
/// Legacy WAL delete marker (no CRC).
pub(super) const LEGACY_DELETE_MARKER: u8 = 2;
/// CRC32-protected store marker.
pub(super) const CRC_STORE_MARKER: u8 = 0xC3;
/// CRC32-protected delete marker.
pub(super) const CRC_DELETE_MARKER: u8 = 0xC4;

// ---------------------------------------------------------------------------
// CRC32 helpers
// ---------------------------------------------------------------------------

/// Computes CRC32 for a WAL store record (marker + id + len + payload).
///
/// # Panics
///
/// Panics if `payload.len()` exceeds `u32::MAX`. Callers must validate length first.
pub(super) fn compute_store_crc(id: u64, payload: &[u8]) -> u32 {
    // Reason: caller validates payload fits in u32 before calling (store validates
    // via try_from, replay reads a u32 length field).
    #[allow(clippy::cast_possible_truncation)]
    let len_u32 = payload.len() as u32;
    let mut buf = Vec::with_capacity(1 + 8 + 4 + payload.len());
    buf.push(CRC_STORE_MARKER);
    buf.extend_from_slice(&id.to_le_bytes());
    buf.extend_from_slice(&len_u32.to_le_bytes());
    buf.extend_from_slice(payload);
    crc32_hash(&buf)
}

/// Computes CRC32 for a WAL delete record (marker + id).
pub(super) fn compute_delete_crc(id: u64) -> u32 {
    let mut buf = [0u8; 1 + 8];
    buf[0] = CRC_DELETE_MARKER;
    buf[1..9].copy_from_slice(&id.to_le_bytes());
    crc32_hash(&buf)
}

// ---------------------------------------------------------------------------
// WAL record writing
// ---------------------------------------------------------------------------

/// Appends the CRC-protected store record of `payload` under `id` to
/// `records`, and returns where its length field is in them: what the index
/// keeps of a record.
///
/// # Errors
///
/// `InvalidData` for a payload that does not serialize, `InvalidInput` for
/// one past `u32::MAX` bytes.
pub(super) fn push_store_record(
    records: &mut Vec<u8>,
    id: u64,
    payload: &serde_json::Value,
) -> io::Result<u64> {
    // Marker(0xC3) | ID(8) | Len placeholder(4)
    let start = records.len();
    records.push(CRC_STORE_MARKER);
    records.extend_from_slice(&id.to_le_bytes());
    let length_field = records.len();
    records.extend_from_slice(&0u32.to_le_bytes());

    // Serialized in place, the length patched in once it is known.
    let payload_start = records.len();
    serde_json::to_writer(&mut *records, payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let payload_len = u32::try_from(records.len() - payload_start)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Payload too large"))?;
    records[length_field..payload_start].copy_from_slice(&payload_len.to_le_bytes());

    let crc = crc32_hash(&records[start..]);
    records.extend_from_slice(&crc.to_le_bytes());
    Ok(length_field as u64)
}

/// Appends the CRC-protected tombstones of `ids` to `records`:
/// `Marker(0xC4) | ID(8) | CRC32(4)` each.
pub(super) fn push_tombstones(records: &mut Vec<u8>, ids: &[u64]) {
    records.reserve(ids.len() * 13);
    for &id in ids {
        records.push(CRC_DELETE_MARKER);
        records.extend_from_slice(&id.to_le_bytes());
        records.extend_from_slice(&compute_delete_crc(id).to_le_bytes());
    }
}

/// Appends to `records` a store record of `id` whose payload is `stored`,
/// byte for byte.
pub(super) fn push_stored_copy(records: &mut Vec<u8>, id: u64, stored: &StoredPayload) {
    let start = records.len();
    records.push(CRC_STORE_MARKER);
    records.extend_from_slice(&id.to_le_bytes());
    records.extend_from_slice(&stored.0);
    let crc = crc32_hash(&records[start..]);
    records.extend_from_slice(&crc.to_le_bytes());
}

// ---------------------------------------------------------------------------
// Stored payload reading
// ---------------------------------------------------------------------------

/// How many bytes the length field of a store record takes.
const LENGTH_FIELD: usize = 4;

/// A payload as its record holds it: its length field, then its bytes. What
/// the bytes are is not looked at.
pub(crate) struct StoredPayload(Vec<u8>);

impl StoredPayload {
    /// A payload of no bytes: no JSON, so an error of every read.
    pub(super) fn unreadable() -> Self {
        Self(vec![0; LENGTH_FIELD])
    }

    /// The bytes behind the length field.
    pub(super) fn payload(&self) -> &[u8] {
        &self.0[LENGTH_FIELD..]
    }

    /// The JSON those bytes hold.
    ///
    /// # Errors
    ///
    /// `InvalidData` when they hold none.
    pub(crate) fn decoded(&self) -> io::Result<serde_json::Value> {
        serde_json::from_slice(self.payload())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// Reads the stored payload whose length field is at `offset` of a log of
/// `log_len` bytes, by `read_at`: it fills a buffer from a position of the
/// log. The declared length is bounded by the bytes remaining after the
/// field (OOM guard #897/#898) before anything is allocated.
///
/// # Errors
///
/// The error of `read_at`, or `InvalidData` for a length past `log_len`.
pub(super) fn read_stored(
    read_at: impl Fn(&mut [u8], u64) -> io::Result<()>,
    offset: u64,
    log_len: u64,
) -> io::Result<StoredPayload> {
    let mut length_field = [0u8; LENGTH_FIELD];
    read_at(&mut length_field, offset)?;
    let declared = u32::from_le_bytes(length_field);
    let start = offset.saturating_add(LENGTH_FIELD as u64);
    if u64::from(declared) > log_len.saturating_sub(start) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload length exceeds file size",
        ));
    }
    let len = usize::try_from(declared)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "payload length overflow"))?;

    let mut stored = vec![0u8; LENGTH_FIELD + len];
    stored[..LENGTH_FIELD].copy_from_slice(&length_field);
    read_at(&mut stored[LENGTH_FIELD..], start)?;
    Ok(StoredPayload(stored))
}

/// Reads the stored payload whose length field is at `position` of what `log`
/// accepted, whether its file has it yet or not.
///
/// # Errors
///
/// Those of [`read_stored`], for a log that ends where `log` does.
pub(super) fn read_accepted_payload(log: &AppendLog, position: u64) -> io::Result<StoredPayload> {
    read_stored(|buf, at| log.read_accepted(buf, at), position, log.end())
}

/// Reads `buf.len()` bytes from `file` starting at absolute `offset` without
/// disturbing any shared file cursor.
///
/// Uses positional I/O (`pread` on Unix via [`std::os::unix::fs::FileExt`],
/// overlapped `ReadFile` on Windows via [`std::os::windows::fs::FileExt`]), so
/// the same `&File` can be read concurrently from many threads under a shared
/// lock — the offset is passed to the syscall rather than seeked on the handle.
///
/// [`std::os::windows::fs::FileExt`]: https://doc.rust-lang.org/std/os/windows/fs/trait.FileExt.html
#[cfg(unix)]
pub(super) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

/// Windows counterpart to [`read_exact_at`]. `seek_read` carries the offset in
/// an `OVERLAPPED` structure (it does not rely on the shared cursor), so it is
/// safe under concurrent shared-locked reads; it may return short, so loop
/// until `buf` is filled.
#[cfg(windows)]
pub(super) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut filled = 0usize;
    while filled < buf.len() {
        let read = file.seek_read(&mut buf[filled..], offset + filled as u64)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "failed to fill whole buffer",
            ));
        }
        filled += read;
    }
    Ok(())
}
