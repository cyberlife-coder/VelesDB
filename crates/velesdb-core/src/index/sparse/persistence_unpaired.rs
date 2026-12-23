//! The upsert entries of a sparse WAL that declare more pairs than they
//! hold.
//!
//! A sparse vector whose `indices` were longer than its `values` was
//! accepted by 8.2.0: it wrote the pairs the two had in common, and declared
//! the length of `indices` in the entry's length prefix and in its count of
//! pairs. A replay that believes them reads the entries behind it as this
//! one's pairs, stops in the middle of another, and loses the rows behind
//! it. Where such an entry ends is found in the bytes: at the first of its
//! pairs' boundaries where another entry starts.
//!
//! A write is refused now for such a vector
//! (`validation::validate_sparse_parts_are_paired`), and an entry with a CRC
//! (`index::wal_framing`) is never one of them.

use std::borrow::Cow;

use super::persistence_wal::{WAL_OP_DELETE, WAL_OP_UPSERT};
use crate::index::wal_framing::{next_entry, CRC_FRAME};

/// The length of a delete: its opcode and id.
const DELETE_LENGTH: u32 = 1 + 8;
/// The length of an upsert without its pairs: its opcode, id and count.
const UPSERT_LENGTH: u32 = 1 + 8 + 4;
/// A pair: a `u32` term and an `f32` weight.
const PAIR: usize = 4 + 4;
/// A delete with its length prefix.
const DELETE_ENTRY: usize = 4 + DELETE_LENGTH as usize;
/// What is before an upsert's pairs, its length prefix included.
const UPSERT_HEADER: usize = 4 + UPSERT_LENGTH as usize;

/// `data`, a sparse WAL's bytes, with every entry from `start` on declaring
/// the pairs it holds. Only the length and the count of an entry change,
/// where they are: every entry stays at its offset, and a file without such
/// an entry is borrowed as it is.
pub(super) fn with_true_lengths(data: &[u8], start: usize) -> Cow<'_, [u8]> {
    let mut bytes = Cow::Borrowed(data);
    let mut pos = start;
    while let Some(entry) = Entry::at(data, pos) {
        pos = match entry {
            Entry::Upsert { pairs } => {
                let held = held_pairs(data, pos, pairs);
                if held < pairs {
                    declare(bytes.to_mut(), pos, held);
                }
                pos + UPSERT_HEADER + held * PAIR
            }
            Entry::Delete => pos + DELETE_ENTRY,
            Entry::Framed { end } => end,
        };
    }
    bytes
}

/// The pairs the upsert at `pos` holds, of the `declared` ones.
fn held_pairs(data: &[u8], pos: usize, declared: usize) -> usize {
    let first = pos + UPSERT_HEADER;
    let whole = data.len().saturating_sub(first) / PAIR;
    (0..declared.min(whole + 1))
        .find(|pairs| entry_starts(data, first + pairs * PAIR))
        .unwrap_or(declared)
}

/// Whether an entry starts at `pos`. The header of a delete without a CRC is
/// five bytes that a pair can hold too, so one counts by what is behind it:
/// another entry, or the end of the data.
fn entry_starts(data: &[u8], mut pos: usize) -> bool {
    loop {
        match Entry::at(data, pos) {
            Some(Entry::Delete) if pos + DELETE_ENTRY == data.len() => return true,
            Some(Entry::Delete) => pos += DELETE_ENTRY,
            Some(Entry::Upsert { .. } | Entry::Framed { .. }) => return true,
            None => return false,
        }
    }
}

/// What the bytes at an offset are the start of.
enum Entry {
    /// An upsert without a CRC, declaring `pairs`.
    Upsert { pairs: usize },
    /// A delete without a CRC.
    Delete,
    /// An entry whose CRC is that of its bytes, ending at `end`.
    Framed { end: usize },
}

impl Entry {
    /// The entry whose length prefix is at `pos`, if its length is the one
    /// its opcode, and for an upsert its count of pairs, call for.
    fn at(data: &[u8], pos: usize) -> Option<Self> {
        let prefix = read_u32(data, pos)?;
        let entry = match (*data.get(pos + 4)?, prefix & !CRC_FRAME) {
            (WAL_OP_DELETE, DELETE_LENGTH) => Self::Delete,
            (WAL_OP_UPSERT, length) => Self::Upsert {
                pairs: counted_pairs(data, pos, length)?,
            },
            _ => return None,
        };
        if prefix & CRC_FRAME == 0 {
            return Some(entry);
        }
        next_entry(data, pos, "sparse WAL")
            .filter(|frame| frame.intact)
            .map(|frame| Self::Framed { end: frame.end })
    }
}

/// The count of pairs of the upsert at `pos`, if its `length` is theirs.
fn counted_pairs(data: &[u8], pos: usize, length: u32) -> Option<usize> {
    let count = read_u32(data, pos + UPSERT_HEADER - 4)?;
    let expected = u64::from(count) * PAIR as u64 + u64::from(UPSERT_LENGTH);
    (u64::from(length) == expected).then_some(count as usize)
}

fn read_u32(data: &[u8], pos: usize) -> Option<u32> {
    let bytes = data.get(pos..pos.checked_add(4)?)?;
    bytes.try_into().ok().map(u32::from_le_bytes)
}

/// Has the upsert at `pos` declare `pairs`, fewer than it did.
fn declare(bytes: &mut [u8], pos: usize, pairs: usize) {
    tracing::warn!(
        pairs,
        "sparse WAL entry at offset {pos} declares more pairs than it holds: read with those it has"
    );
    // Fewer than a count and a length that each fit a `u32`.
    let count = u32::try_from(pairs).unwrap_or(u32::MAX);
    let length = u32::try_from(pairs * PAIR + UPSERT_HEADER - 4).unwrap_or(u32::MAX);
    bytes[pos..pos + 4].copy_from_slice(&length.to_le_bytes());
    bytes[pos + UPSERT_HEADER - 4..pos + UPSERT_HEADER].copy_from_slice(&count.to_le_bytes());
}

#[cfg(test)]
#[path = "persistence_unpaired_tests.rs"]
mod tests;
