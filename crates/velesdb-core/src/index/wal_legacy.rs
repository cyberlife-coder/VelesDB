//! What 8.2.0 left in a WAL: its entries, as bytes, and which of them are
//! certain.
//!
//! An entry is plain when it is whole and hides the header of no other
//! ([`Layout::header_in`]). A log of plain entries is read as they come.
//! Anywhere else the reading that supposes least is searched (`reading`),
//! from [`CERTAIN`] entries before the first that is not plain to the middle
//! of the next run of plain ones twice as long ([`next_certain`]).
//!
//! Such a run is certain. To cross plain entries out of step with them, a
//! reading needs a tear every few entries: what begins inside one is a few
//! bytes of a tear, or a removal in the pair of a row, and never two of
//! those one behind the other. To read them as they are costs nothing, and
//! a tear or two to leave the other reading and to take it up again.

use std::borrow::Cow;
use std::ops::Range;

use rustc_hash::FxHashSet;

use super::reading::{Piece, What};
use super::{WalEntries, CRC_FRAME};

/// How many plain entries make what is behind them certain: many times the
/// tears it costs to leave them.
pub(super) const CERTAIN: usize = 64;

/// The body of a removal: its opcode, then an id.
const REMOVAL: usize = 1 + 8;
/// The opcode of an entry that adds something.
const ADD: u8 = 1;
/// The body of a row or of a text without what it counts: opcode, id, count.
const COUNTED: usize = 1 + 8 + 4;
/// The frame of a row without its pairs, and a pair: a term and a weight.
pub(super) const ROW: usize = 4 + COUNTED;
pub(super) const PAIR: usize = 4 + 4;
/// What the content of an edge begins with, and the length of the shortest.
const EDGE: &[u8] = b"{\"id\":";
const SHORTEST_EDGE: usize = 57;

/// What the entries of a WAL look like: an opcode and an id for a removal,
/// and for an entry that adds something:
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// The JSON of an edge.
    Edges,
    /// An id, a count and as many pairs.
    Rows,
    /// An id, a length and as many bytes.
    Texts,
}

/// The first bytes of an entry, enough of them to tell it from others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Header {
    /// Five bytes: a length and an opcode.
    Removal,
    /// At least eleven that agree with one another.
    Add,
}

fn length_at(data: &[u8], at: usize) -> Option<usize> {
    let prefix = data.get(at..)?.first_chunk::<4>()?;
    Some(u32::from_le_bytes(*prefix) as usize)
}

impl Layout {
    fn removes(self, opcode: u8) -> bool {
        opcode == 2 || opcode == 3 && self == Self::Edges
    }

    /// Whether an entry that adds something may have a body of `len` bytes.
    fn adds(self, len: usize) -> bool {
        len < CRC_FRAME as usize
            && match self {
                Self::Edges => len > SHORTEST_EDGE,
                Self::Rows => len >= COUNTED && (len - COUNTED).is_multiple_of(PAIR),
                Self::Texts => len >= COUNTED,
            }
    }

    /// The header at `at`, of a frame without a CRC.
    pub(super) fn header_at(self, data: &[u8], at: usize) -> Option<Header> {
        self.header_of(length_at(data, at)?, &data[at + 4..])
    }

    /// Whether what is at `at` begins as a frame with a CRC does: with the
    /// bit that says so, the header of an entry.
    pub(super) fn begins_with_a_crc(self, data: &[u8], at: usize) -> bool {
        let prefix = data.get(at..).and_then(|rest| rest.first_chunk::<4>());
        let declared = prefix.map_or(0, |prefix| u32::from_le_bytes(*prefix));
        let len = (declared & !CRC_FRAME) as usize;
        declared & CRC_FRAME != 0 && self.header_of(len, &data[at + 4..]).is_some()
    }

    /// Whether a frame with a CRC that begins at `at`, and whose CRC does not
    /// hold, may be a torn entry of 8.2.0 and the next: the first bytes of a
    /// removal, then those of an edge whose length has the bytes of a CRC's
    /// bit and of an opcode, `80 02`. The length of a removal or of a row
    /// begins with an odd byte, never with that bit alone.
    pub(super) fn may_be_two_of_8_2_0(self, data: &[u8], at: usize) -> bool {
        self == Self::Edges && data.get(at + 4).is_some_and(|&opcode| self.removes(opcode))
    }

    /// The header of an entry whose body has `len` bytes and begins `body`.
    fn header_of(self, len: usize, body: &[u8]) -> Option<Header> {
        match *body.first()? {
            ADD if self.agrees(len, body) => Some(Header::Add),
            opcode if len == REMOVAL && self.removes(opcode) => Some(Header::Removal),
            _ => None,
        }
    }

    /// Whether an entry that adds something may have a body of `len` bytes and
    /// of the content that `body` begins with.
    fn agrees(self, len: usize, body: &[u8]) -> bool {
        let count = || length_at(body, COUNTED - 4);
        self.adds(len)
            && match self {
                Self::Edges => body[1..].starts_with(EDGE),
                Self::Rows => count() == Some((len - COUNTED) / PAIR),
                Self::Texts => count() == Some(len - COUNTED),
            }
    }

    /// Whether a header begins `within` the data, but for that of a removal
    /// at an offset that is `pairs` modulo [`PAIR`] ([`Self::pairs_of`]).
    pub(super) fn header_in(self, data: &[u8], within: Range<usize>, pairs: usize) -> bool {
        let opcodes = data.get(within.start + 4..).unwrap_or_default();
        let mut opcodes = opcodes.iter().take(within.len()).enumerate();
        let found = opcodes.find(|&(n, &opcode)| {
            matches!(opcode, 1..=3)
                && match self.header_at(data, within.start + n) {
                    Some(Header::Removal) => (within.start + n) % PAIR != pairs,
                    header => header.is_some(),
                }
        });
        #[cfg(test)]
        super::work::add(found.map_or(within.len(), |(n, _)| n));
        found.is_some()
    }

    /// Where the pairs of the row that begins at `at`, whole or torn, may
    /// begin, modulo [`PAIR`]: a term 9 and a weight with the low byte 2 are
    /// what a removal begins with. [`PAIR`] itself for what is no row.
    pub(super) fn pairs_of(self, data: &[u8], at: usize) -> usize {
        match data.get(at + 4) {
            Some(&ADD) if self == Self::Rows => (at + ROW) % PAIR,
            _ => PAIR,
        }
    }

    /// How many of the bytes at `at` an entry longer than them may begin
    /// with. `control` is where the first byte below 0x20 is, from the
    /// content of an edge at `at` on: JSON holds none.
    pub(super) fn torn_at(self, data: &[u8], at: usize, control: usize) -> usize {
        let rest = &data[at..];
        let of_length = |&n: &usize| self.may_be_length(&rest[..n]);
        let held = (1..=rest.len().min(4)).take_while(of_length).count();
        let (Some(len), Some(&opcode), 4) = (length_at(rest, 0), rest.get(4), held) else {
            return held;
        };
        let most = rest.len().min(4 + len - 1);
        if opcode == ADD && self.adds(len) {
            return self.torn_add(&rest[..most], len, control - at);
        }
        if len == REMOVAL && self.removes(opcode) {
            return most;
        }
        4
    }

    /// How many bytes of `rest`, from the length on, an entry with a body of
    /// `len` bytes that adds something may begin with: those before the first
    /// that differs from what is known of its content.
    fn torn_add(self, rest: &[u8], len: usize, control: usize) -> usize {
        let count = pairs_in(4 + len);
        let (from, known, all) = match self {
            Self::Edges => (5, EDGE, rest.len().min(control)),
            _ => (ROW - 4, &count[..], rest.len()),
        };
        let content = rest.iter().skip(from).zip(known);
        let differs = content.enumerate().find(|(_, (a, b))| a != b);
        differs.map_or(all, |(n, _)| from + n)
    }

    /// Whether the data from `at` on may be one torn entry, or that and
    /// zeros. Of a text it is not asked.
    pub(super) fn may_be_a_tail(self, data: &[u8], at: usize) -> bool {
        let content = data[at..].iter().skip(5);
        let control = content.take_while(|&&byte| byte >= 0x20).count();
        let torn = at + self.torn_at(data, at, at + 5 + control);
        self == Self::Texts || data[torn..].iter().all(|&byte| byte == 0)
    }

    /// Whether the length of an entry may begin with `bytes`, four at most.
    fn may_be_length(self, bytes: &[u8]) -> bool {
        match (length_at(bytes, 0), self) {
            (Some(len), _) => len == REMOVAL || self.adds(len),
            (None, Self::Rows) => {
                bytes[0] as usize % PAIR == COUNTED % PAIR
                    || bytes[0] as usize == REMOVAL && bytes[1..].iter().all(|&byte| byte == 0)
            }
            (None, _) => true,
        }
    }
}

/// The count of the pairs in a row's frame of `len` bytes, as it holds it.
fn pairs_in(len: usize) -> [u8; 4] {
    let pairs = len.saturating_sub(ROW) / PAIR;
    u32::try_from(pairs).unwrap_or(u32::MAX).to_le_bytes()
}

/// The plain entry at `at`, and where it ends.
pub(super) fn plain_at<W: WalEntries>(data: &[u8], at: usize) -> Option<(W::Entry, usize)> {
    let end = (at + 4).checked_add(length_at(data, at)?)?;
    let body = data.get(at + 4..end)?;
    let pairs = W::LAYOUT.pairs_of(data, at);
    if W::LAYOUT.header_in(data, at + 1..end, pairs) {
        return None;
    }
    #[cfg(test)]
    super::work::add(body.len());
    Some((W::decode(body).ok()?, end))
}

/// The first offset behind `at` that is certain: [`CERTAIN`] plain entries
/// end there, and as many begin; or the end of the data.
pub(super) fn next_certain<W: WalEntries>(data: &[u8], at: usize) -> usize {
    let mut walked = FxHashSet::default();
    let run_from = |first: usize| {
        let mut certain = first;
        let mut end = first;
        for entry in 0..2 * CERTAIN {
            if entry == CERTAIN {
                certain = end;
            }
            // Walked from an offset before `first`, it was too short a run.
            let new = walked.insert(end);
            end = plain_at::<W>(data, end).filter(|_| new)?.1;
        }
        Some(certain)
    };
    #[cfg(test)]
    super::work::add(data.len() - at);
    (at + 1..data.len())
        .filter(|&first| W::LAYOUT.header_at(data, first).is_some())
        .find_map(run_from)
        .unwrap_or(data.len())
}

/// The body of the entry that `piece` is: a row that holds fewer pairs than
/// it counts counts those it holds.
pub(super) fn body_of(data: &[u8], piece: Piece) -> Cow<'_, [u8]> {
    let body = &data[piece.at + 4..piece.end];
    if piece.what != What::Short {
        return Cow::Borrowed(body);
    }
    let mut row = body.to_vec();
    row[COUNTED - 4..COUNTED].copy_from_slice(&pairs_in(4 + body.len()));
    Cow::Owned(row)
}
