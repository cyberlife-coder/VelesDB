//! The entries of a sparse WAL, as its replay reads them, and the upserts
//! among them that declare more pairs than they hold.
//!
//! A sparse vector whose `indices` were longer than its `values` was
//! accepted by 8.2.0: it wrote the pairs the two had in common, and declared
//! the length of `indices` in the entry's length prefix and in its count of
//! pairs. A replay that believes them reads the entries behind it as this
//! one's pairs, stops in the middle of another, and loses the rows behind
//! it. Such an entry ends where the next one starts, and is read with the
//! pairs before that ([`WalEntries::decode_overstated`]). The same bytes that end
//! between two pairs are a torn entry: nothing tells it from the row.
//!
//! A write is refused now for such a vector
//! (`validation::validate_sparse_parts_are_paired`), and an entry with a CRC
//! (`index::wal_framing`) is never one of them.

use super::inverted_index::SparseInvertedIndex;
use super::persistence_wal::{WAL_OP_DELETE, WAL_OP_UPSERT};
use super::types::SparseVector;
use crate::index::wal_framing::{id_entry, id_entry_len, WalEntries, CRC_FRAME};

/// The length of an upsert without its pairs: its opcode, id and count.
const UPSERT_LENGTH: usize = 1 + 8 + 4;
/// A pair: a `u32` term and an `f32` weight.
const PAIR: usize = 4 + 4;

/// An entry of a sparse WAL.
pub(super) enum SparseOp {
    Upsert { id: u64, vector: SparseVector },
    Delete { id: u64 },
}

/// The entries of a sparse WAL, replayed into an index.
pub(super) struct SparseEntries<'i> {
    pub(super) index: &'i SparseInvertedIndex,
}

impl WalEntries for SparseEntries<'_> {
    type Entry<'a> = SparseOp;

    fn may_be(len: usize, bytes: &[u8]) -> bool {
        match (bytes.first(), Upsert::of(bytes)) {
            (None, _) => true,
            (Some(_), Some(upsert)) => len as u64 == upsert.declared_length(),
            (Some(&WAL_OP_UPSERT), None) => {
                len >= UPSERT_LENGTH && (len - UPSERT_LENGTH).is_multiple_of(PAIR)
            }
            (Some(&op), None) => op == WAL_OP_DELETE && id_entry_len(len),
        }
    }

    fn decode(body: &[u8]) -> Result<SparseOp, String> {
        let Some((&op, rest)) = body.split_first() else {
            return Err("an empty body".to_owned());
        };
        match op {
            WAL_OP_UPSERT => {
                let upsert = Upsert::of(body).ok_or_else(|| {
                    format!(
                        "an upsert entry of {} bytes, short of its header",
                        body.len()
                    )
                })?;
                upsert.whole()
            }
            WAL_OP_DELETE => id_entry(rest).map(|id| SparseOp::Delete { id }),
            unknown => Err(format!("unknown opcode 0x{unknown:02x}")),
        }
    }

    /// The length of an upsert is that of the pairs it counts: 72 bits of
    /// its header are fixed by one another.
    fn stands_out(entry: &SparseOp) -> bool {
        matches!(entry, SparseOp::Upsert { .. })
    }

    fn opens_overstated(bytes: &[u8]) -> bool {
        let Some((prefix, body)) = bytes.split_first_chunk::<4>() else {
            return false;
        };
        let length = u32::from_le_bytes(*prefix);
        length & CRC_FRAME == 0
            && Upsert::of(body).is_some_and(|upsert| u64::from(length) == upsert.declared_length())
    }

    fn decode_overstated(body: &[u8]) -> Option<SparseOp> {
        Upsert::of(body)?.holding_less()
    }

    fn apply(&mut self, entry: SparseOp) {
        match entry {
            SparseOp::Upsert { id, vector } => self.index.insert(id, &vector),
            SparseOp::Delete { id } => {
                self.index.delete(id);
            }
        }
    }
}

/// The body of an upsert: the id, the count of pairs, and the bytes behind
/// them, which hold that many pairs or not.
struct Upsert<'a> {
    id: u64,
    count: u32,
    pairs: &'a [u8],
}

impl<'a> Upsert<'a> {
    /// The upsert `body` begins with; `None` when it is another entry, or
    /// too short for the header of one.
    fn of(body: &'a [u8]) -> Option<Self> {
        let (&op, rest) = body.split_first()?;
        let (id, rest) = rest.split_first_chunk::<8>()?;
        let (count, pairs) = rest.split_first_chunk::<4>()?;
        (op == WAL_OP_UPSERT).then(|| Self {
            id: u64::from_le_bytes(*id),
            count: u32::from_le_bytes(*count),
            pairs,
        })
    }

    /// The length a prefix declares for its count of pairs.
    fn declared_length(&self) -> u64 {
        UPSERT_LENGTH as u64 + self.declared_pairs()
    }

    /// The length of the pairs it counts, in u64: an untrusted count cannot
    /// wrap.
    fn declared_pairs(&self) -> u64 {
        u64::from(self.count) * PAIR as u64
    }

    /// The entry, if it holds the pairs it counts and nothing else.
    fn whole(&self) -> Result<SparseOp, String> {
        if self.declared_pairs() == self.pairs.len() as u64 {
            return Ok(self.with_pairs());
        }
        Err(format!(
            "an upsert entry declaring {} pairs and holding {} bytes of them",
            self.count,
            self.pairs.len()
        ))
    }

    /// The entry, if it holds whole pairs, fewer than it counts.
    fn holding_less(&self) -> Option<SparseOp> {
        let held = self.pairs.len();
        let fewer = held.is_multiple_of(PAIR) && (held as u64) < self.declared_pairs();
        fewer.then(|| {
            tracing::warn!(
                id = self.id,
                declared = self.count,
                held = held / PAIR,
                "a sparse WAL entry declares more pairs than it holds: read with those it has"
            );
            self.with_pairs()
        })
    }

    fn with_pairs(&self) -> SparseOp {
        let (pairs, _) = self.pairs.as_chunks::<PAIR>();
        let pairs = pairs.iter().map(|&[t0, t1, t2, t3, w0, w1, w2, w3]| {
            (
                u32::from_le_bytes([t0, t1, t2, t3]),
                f32::from_le_bytes([w0, w1, w2, w3]),
            )
        });
        SparseOp::Upsert {
            id: self.id,
            vector: SparseVector::new(pairs.collect()),
        }
    }
}

#[cfg(test)]
#[path = "persistence_unpaired_tests.rs"]
mod tests;
