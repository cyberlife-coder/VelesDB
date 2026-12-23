//! WAL record I/O helpers for log-structured payload storage.
//!
//! Contains WAL format markers, CRC computation, and record serialization.
//! Extracted from `log_payload.rs` to keep file NLOC within limits.

use super::snapshot::crc32_hash;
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

/// The CRC-protected tombstones of `ids`, one after the other:
/// `Marker(0xC4) | ID(8) | CRC32(4)` each.
pub(super) fn tombstones(ids: &[u64]) -> Vec<u8> {
    let mut records = Vec::with_capacity(ids.len() * 13);
    for &id in ids {
        records.push(CRC_DELETE_MARKER);
        records.extend_from_slice(&id.to_le_bytes());
        records.extend_from_slice(&compute_delete_crc(id).to_le_bytes());
    }
    records
}
