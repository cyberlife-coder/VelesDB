//! The least surprising reading of bytes that 8.2.0 wrote, some of them
//! torn.
//!
//! 8.2.0 wrote whole entries and beginnings of entries — tears —, one
//! behind the other, and nothing tells where one ends. A reading is a
//! partition of the bytes into entries and tears; it pays [`TEAR`] for each
//! tear it supposes and [`HIDDEN`] for each header of an entry it leaves
//! inside a piece, whatever that piece is. The cheapest is read. Between
//! equals it is the one that sets fewest bytes aside; between equals still,
//! at the first offset where they differ, a whole entry before a torn one
//! and a short piece before a long one.
//!
//! A tear is the beginning of an entry longer than itself, or a run of
//! zeros, which a power cut leaves. A row cut between two of its pairs may
//! also be one that 8.2.0 took with more indices than values
//! (`sparse/persistence_unpaired.rs`): it pays as a tear, and is read with
//! the pairs it holds. Bytes that begin no entry, altered on the disk, are a
//! piece of their own, for [`NO_ENTRY`].
//!
//! # What it costs
//!
//! One pass from the end finds the cheapest piece at each offset, from what
//! the offsets behind it cost: an entry's end is known, and that of a tear
//! is the best of a range behind it, which a stack holds in order ([`Ends`];
//! an offset enters each once and leaves it once) and a binary search finds.
//! The headers inside a piece are counted by binary search too. An edge is
//! decoded only where no byte below 0x20 is in its content; the opcode of
//! any other is one, so no byte is decoded twice.

use std::ops::Range;

use super::legacy::{Header, Layout, PAIR, ROW};
use super::WalEntries;

/// A tear: one for each write that a full disk or a crash cut.
const TEAR: i64 = 2;
/// A header inside a piece: more than one tear, for a torn entry that the
/// entry behind it completes looks whole; less than two, for a row may hold
/// those bytes by chance.
const HIDDEN: i64 = 3;
/// Bytes that begin no entry, altered since they were written: as much as
/// four tears, for a reading that needs none is the likelier; no more, or two
/// such places would be one with all the entries between them.
const NO_ENTRY: i64 = 4 * TEAR;

/// What a reading makes of a piece of the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum What {
    /// A whole entry.
    Entry,
    /// A row that holds fewer pairs than it counts.
    Short,
    /// A tear.
    Aside,
}

/// The data from `at` to `end`, in a reading.
#[derive(Debug, Clone, Copy)]
pub(super) struct Piece {
    pub(super) what: What,
    pub(super) at: usize,
    pub(super) end: usize,
}

impl Piece {
    pub(super) fn range(self) -> Range<usize> {
        self.at..self.end
    }
}

/// The cheapest reading from an offset on: what it pays, how many bytes it
/// sets aside, and its first piece.
#[derive(Debug, Clone, Copy)]
struct Best {
    cost: i64,
    aside: usize,
    piece: Piece,
    /// What a short row pays here that ends there ([`Pass::push`]).
    short: i64,
}

/// Where a piece may end, the last offset first, without those that a
/// nearer one is as good as: what it pays there, the bytes set aside, and
/// the offset.
#[derive(Default)]
struct Ends(Vec<(i64, usize, usize)>);

impl Ends {
    fn push(&mut self, cost: i64, aside: usize, at: usize) {
        while self
            .0
            .last()
            .is_some_and(|last| (last.0, last.1) >= (cost, aside))
        {
            #[cfg(test)]
            super::work::add(0);
            self.0.pop();
        }
        self.0.push((cost, aside, at));
    }

    /// The best end up to `last`.
    fn best(&self, last: usize) -> Option<(i64, usize, usize)> {
        #[cfg(test)]
        super::work::add(self.0.len().checked_ilog2().unwrap_or(0) as usize);
        let beyond = self.0.partition_point(|&(_, _, at)| at > last);
        self.0.get(beyond).copied()
    }
}

/// The headers behind an offset, the last one first: those of removals by
/// their offset modulo [`PAIR`], then the others.
#[derive(Default)]
struct Headers {
    by: [Vec<usize>; PAIR + 1],
    all: usize,
}

impl Headers {
    fn push(&mut self, header: Header, at: usize) {
        self.all += 1;
        self.by[if header == Header::Removal {
            at % PAIR
        } else {
            PAIR
        }]
        .push(at);
    }

    /// What those cost that begin before `end` inside a piece whose pairs
    /// begin at `pairs` ([`Layout::pairs_of`]).
    fn before(&self, end: usize, pairs: usize) -> i64 {
        let counted = (0..=PAIR).filter(|&by| by != pairs || by == PAIR);
        let beyond = |by: usize| self.by[by].partition_point(|&at| at >= end);
        price(counted.map(|by| self.by[by].len() - beyond(by)).sum())
    }

    /// What all of them cost there.
    fn all(&self, pairs: usize) -> i64 {
        let excepted = if pairs < PAIR {
            self.by[pairs].len()
        } else {
            0
        };
        price(self.all - excepted)
    }
}

/// What `hidden` headers cost.
fn price(hidden: usize) -> i64 {
    i64::try_from(hidden).unwrap_or(i64::MAX / HIDDEN) * HIDDEN
}

/// The pass over the data, from its end.
struct Pass<'a> {
    data: &'a [u8],
    layout: Layout,
    is_entry: fn(&[u8]) -> bool,
    /// The best reading from each offset on, the last one first.
    best: Vec<Best>,
    headers: Headers,
    /// The ends of tears, by where the pairs of the torn entry begin.
    tears: [Ends; PAIR + 1],
    /// The ends of short rows, by their offset modulo [`PAIR`]: a row's
    /// first is behind its count.
    shorts: [Ends; PAIR],
    /// The first byte below 0x20 behind an opcode at the offset's.
    control: usize,
    /// Where the zeros end that begin at the offset.
    zeros: usize,
}

/// The pieces of the least surprising reading of `within` the data.
pub(super) fn read<W: WalEntries>(data: &[u8], within: Range<usize>) -> Vec<Piece> {
    let data = &data[..within.end];
    let mut pass = Pass::over(data, W::LAYOUT, |body| W::decode(body).is_ok());
    for at in within.clone().rev() {
        pass.step(at);
    }
    let mut pieces = Vec::new();
    let mut at = within.start;
    while at < data.len() {
        let piece = pass.from(at).piece;
        pieces.push(piece);
        at = piece.end;
    }
    pieces
}

impl<'a> Pass<'a> {
    fn over(data: &'a [u8], layout: Layout, is_entry: fn(&[u8]) -> bool) -> Self {
        let (at, end) = (data.len(), data.len());
        let nothing = Best {
            cost: 0,
            aside: 0,
            piece: Piece {
                what: What::Aside,
                at,
                end,
            },
            short: 0,
        };
        let mut pass = Self {
            data,
            layout,
            is_entry,
            best: Vec::new(),
            headers: Headers::default(),
            tears: std::array::from_fn(|_| Ends::default()),
            shorts: std::array::from_fn(|_| Ends::default()),
            control: end,
            zeros: end,
        };
        pass.push(at, nothing);
        pass
    }

    fn from(&self, at: usize) -> Best {
        self.best[self.data.len() - at]
    }

    fn step(&mut self, at: usize) {
        #[cfg(test)]
        super::work::add(0);
        if self.data.get(at + 5).is_some_and(|&byte| byte < 0x20) {
            self.control = at + 5;
        }
        if self.data[at] != 0 {
            self.zeros = at;
        }
        if at + ROW < self.data.len() {
            let end = self.from(at + ROW);
            self.shorts[(at + ROW) % PAIR].push(end.short, end.aside, at + ROW);
        }
        let header = self.layout.header_at(self.data, at);
        let pairs = self.layout.pairs_of(self.data, at);
        let torn = at + self.layout.torn_at(self.data, at, self.control);
        let supposed = [
            header.and_then(|_| self.entry(at, pairs)),
            header.and_then(|header| self.short(at, header, pairs)),
            self.tear(at, pairs, TEAR, torn.max(self.zeros)),
            self.tear(at, PAIR, NO_ENTRY, self.data.len()),
        ];
        // The first of the least.
        let least = supposed.into_iter().flatten();
        let least = least.min_by_key(|best| (best.cost, best.aside));
        if let Some(header) = header {
            self.headers.push(header, at);
        }
        if let Some(best) = least {
            self.push(at, best);
        }
    }

    /// The whole entry at `at`.
    fn entry(&self, at: usize, pairs: usize) -> Option<Best> {
        let prefix = self.data[at..].first_chunk::<4>()?;
        let end = (at + 4).checked_add(u32::from_le_bytes(*prefix) as usize)?;
        let body = self.data.get(at + 4..end)?;
        if self.layout == Layout::Edges && body[0] == 1 {
            #[cfg(test)]
            super::work::add(end.min(self.control) - at);
            if self.control < end || !(self.is_entry)(body) {
                return None;
            }
        }
        let behind = self.from(end);
        Some(Best {
            cost: behind.cost + self.headers.before(end, pairs),
            aside: behind.aside,
            piece: Piece {
                what: What::Entry,
                at,
                end,
            },
            short: 0,
        })
    }

    /// The row at `at`, with fewer pairs than it counts and something behind
    /// it: at the end of the data it is torn.
    fn short(&self, at: usize, header: Header, pairs: usize) -> Option<Best> {
        let ends = self.shorts.get(pairs).filter(|_| header == Header::Add)?;
        let prefix = self.data[at..].first_chunk::<4>()?;
        let end = (at + 4).checked_add(u32::from_le_bytes(*prefix) as usize)?;
        let (cost, aside, end) = ends.best(end.checked_sub(PAIR)?)?;
        Some(Best {
            cost: cost + TEAR + self.headers.all(pairs),
            aside,
            piece: Piece {
                what: What::Short,
                at,
                end,
            },
            short: 0,
        })
    }

    /// The bytes from `at` on, up to `last` at most, set aside for `cost`.
    fn tear(&self, at: usize, pairs: usize, cost: i64, last: usize) -> Option<Best> {
        let (behind, aside, end) = self.tears[pairs].best(last)?;
        Some(Best {
            cost: behind + cost + self.headers.all(pairs),
            aside: aside - at,
            piece: Piece {
                what: What::Aside,
                at,
                end,
            },
            short: 0,
        })
    }

    /// Takes `best` for the reading from `at` on, and lets a piece end
    /// there: it pays what that costs, less the headers that are not inside
    /// it ([`Headers::all`] of a piece adds them back).
    fn push(&mut self, at: usize, mut best: Best) {
        best.short = best.cost - self.headers.all(at % PAIR);
        self.best.push(best);
        let first = if self.layout == Layout::Rows { 0 } else { PAIR };
        for pairs in first..=PAIR {
            let cost = best.cost - self.headers.all(pairs);
            self.tears[pairs].push(cost, best.aside + at, at);
        }
    }
}

#[cfg(test)]
#[path = "wal_reading_tests.rs"]
mod tests;
