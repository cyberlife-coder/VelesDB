//! The entries of a sparse WAL, as its replay reads them.
//!
//! A sparse vector whose `indices` were longer than its `values` was
//! accepted by 8.2.0: it wrote the pairs the two had in common, and declared
//! the length of `indices` in the entry's length prefix and in its count of
//! pairs. A replay that believes them reads the entries behind it as this
//! one's pairs, stops in the middle of another, and loses the rows behind
//! it. The same bytes are those of a row torn between two pairs: the replay
//! reads both where the next entry starts, with the pairs before that
//! (`index::wal_framing`).
//!
//! A write is refused now for such a vector
//! (`validation::validate_sparse_parts_are_paired`), and an entry with a CRC
//! is never one of them.

use super::inverted_index::SparseInvertedIndex;
use super::persistence_wal::{WAL_OP_DELETE, WAL_OP_UPSERT};
use super::types::SparseVector;
use crate::index::wal_framing::{id_entry, Layout, WalEntries};

/// A pair: a `u32` term and an `f32` weight.
const PAIR: usize = 4 + 4;

/// An entry of a sparse WAL.
pub(crate) enum SparseOp {
    Upsert { id: u64, vector: SparseVector },
    Delete { id: u64 },
}

/// The entries of a sparse WAL, replayed into an index.
pub(crate) struct SparseEntries<'i> {
    pub(crate) index: &'i SparseInvertedIndex,
}

impl WalEntries for SparseEntries<'_> {
    type Entry = SparseOp;

    const LAYOUT: Layout = Layout::Rows;

    fn decode(body: &[u8]) -> Result<SparseOp, String> {
        let Some((&op, rest)) = body.split_first() else {
            return Err("an empty body".to_owned());
        };
        match op {
            WAL_OP_UPSERT => upsert(rest),
            WAL_OP_DELETE => id_entry(rest).map(|id| SparseOp::Delete { id }),
            unknown => Err(format!("unknown opcode 0x{unknown:02x}")),
        }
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

/// The upsert whose id, count and pairs are `rest`, if it holds the pairs it
/// counts and nothing else.
fn upsert(rest: &[u8]) -> Result<SparseOp, String> {
    let parts = rest
        .split_first_chunk::<8>()
        .and_then(|(id, rest)| Some((id, rest.split_first_chunk::<4>()?)));
    let Some((id, (count, held))) = parts else {
        return Err(format!(
            "an upsert entry of {} bytes, short of its header",
            1 + rest.len()
        ));
    };
    let count = u32::from_le_bytes(*count);
    let (pairs, over) = held.as_chunks::<PAIR>();
    if pairs.len() as u64 != u64::from(count) || !over.is_empty() {
        return Err(format!(
            "an upsert entry declaring {count} pairs and holding {} bytes of them",
            held.len()
        ));
    }
    let pairs = pairs.iter().map(|&[t0, t1, t2, t3, w0, w1, w2, w3]| {
        (
            u32::from_le_bytes([t0, t1, t2, t3]),
            f32::from_le_bytes([w0, w1, w2, w3]),
        )
    });
    Ok(SparseOp::Upsert {
        id: u64::from_le_bytes(*id),
        vector: SparseVector::new(pairs.collect()),
    })
}

#[cfg(test)]
#[path = "persistence_unpaired_tests.rs"]
mod tests;
