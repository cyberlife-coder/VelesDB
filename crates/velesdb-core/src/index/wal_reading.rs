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
//! Once the headers are found, one pass from the end finds the cheapest
//! piece at each offset, from what the offsets behind it cost: an entry's
//! end is known, and that of a tear is the best of a range behind it, which
//! a stack holds in order ([`Ends`]; an offset enters each once and leaves
//! it once) and a binary search finds. The headers inside a piece are
//! counted by binary search too. An edge is decoded only where no byte
//! below 0x20 is in its content; the opcode of any other is one, so no byte
//! is decoded twice.
//!
//! In memory are the headers and the readings a piece may still end at,
//! which share their [`Pieces`]. At the peak that is, for each byte of the
//! data, up to 3 bytes where one entry in a hundred is torn, 7 where all are
//! whole removals, 12 where each of those is torn, and 18 where the data is
//! nothing but the headers of removals.

use std::collections::VecDeque;
use std::ops::Range;

use rustc_hash::FxHashMap;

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
/// sets aside, and its first piece, among the [`Pieces`].
#[derive(Debug, Clone, Copy, Default)]
struct Best {
    cost: i64,
    aside: usize,
    first: usize,
}

/// A piece that a reading begins with: where, the one behind it, and how many
/// refer to it.
#[derive(Debug, Clone, Copy)]
struct First {
    at: usize,
    behind: usize,
    held: usize,
}

/// The pieces of the readings that one may still end at, and no other.
struct Pieces {
    all: Vec<First>,
    /// What each is.
    what: Vec<What>,
    /// One that is free, the next free one behind it; or none, itself.
    free: usize,
}

impl Pieces {
    /// The end of the data alone: the piece 0, never free.
    fn up_to(at: usize) -> Self {
        let end = First {
            at,
            behind: 0,
            held: 1,
        };
        Self {
            all: vec![end],
            what: vec![What::Aside],
            free: 0,
        }
    }

    fn of(&self, piece: usize) -> First {
        self.all[piece]
    }

    fn at(&self, best: &Best) -> usize {
        self.of(best.first).at
    }

    /// A new piece, before the one that is `behind` it.
    fn add(&mut self, at: usize, what: What, behind: usize) -> usize {
        self.hold(behind);
        let first = First {
            at,
            behind,
            held: 0,
        };
        let piece = self.free;
        if piece == 0 {
            self.all.push(first);
            self.what.push(what);
            return self.all.len() - 1;
        }
        self.free = self.of(piece).behind;
        self.all[piece] = first;
        self.what[piece] = what;
        piece
    }

    /// The pieces of the reading that begins with `first`.
    fn from(&self, first: usize) -> impl Iterator<Item = Piece> + '_ {
        let each = std::iter::successors(Some(first), |&piece| Some(self.of(piece).behind));
        each.take_while(|&piece| piece != 0).map(|piece| {
            let First { at, behind, .. } = self.of(piece);
            let (what, end) = (self.what[piece], self.of(behind).at);
            Piece { what, at, end }
        })
    }

    fn hold(&mut self, piece: usize) {
        self.all[piece].held += 1;
    }

    /// One refers to `piece` no more: when none does, it goes, and refers to
    /// the one behind it no more.
    fn release(&mut self, mut piece: usize) {
        loop {
            let first = &mut self.all[piece];
            first.held -= 1;
            if first.held > 0 {
                return;
            }
            let behind = std::mem::replace(&mut first.behind, self.free);
            self.free = piece;
            piece = behind;
        }
    }
}

/// Where a piece may end, the last offset first, without those that a
/// nearer one is as good as: what it pays there and the bytes set aside.
#[derive(Default)]
struct Ends(Vec<Best>);

impl Ends {
    fn push(&mut self, end: Best, pieces: &mut Pieces) {
        pieces.hold(end.first);
        while let Some(last) = self.0.pop() {
            if (last.cost, last.aside) < (end.cost, end.aside) {
                self.0.push(last);
                break;
            }
            #[cfg(test)]
            super::work::add(0);
            pieces.release(last.first);
        }
        self.0.push(end);
    }

    /// The best end up to `last`.
    fn best(&self, last: usize, pieces: &Pieces) -> Option<Best> {
        #[cfg(test)]
        super::work::add(self.0.len().checked_ilog2().unwrap_or(0) as usize);
        let beyond = self.0.partition_point(|end| pieces.at(end) > last);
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
    pieces: Pieces,
    /// Where an entry ends if there is one at a header, the last at the end:
    /// those before the offset.
    wanted: Vec<usize>,
    /// The best reading from those behind it, and at how many of the headers
    /// before it.
    behind: FxHashMap<usize, (Best, usize)>,
    /// The best reading from each of the last [`ROW`] offsets, as a short row
    /// pays there.
    recent: VecDeque<Best>,
    headers: Headers,
    /// The ends of tears, by where the pairs of the torn entry begin.
    tears: [Ends; PAIR + 1],
    /// The ends of short rows, by their offset modulo [`PAIR`]: a row's
    /// first is behind its count.
    shorts: [Ends; PAIR],
    /// Where each row ends at the last when it is short, in order, by that
    /// offset too: an end that is the best up to none of them is not kept.
    last: [Vec<usize>; PAIR],
    /// The first byte below 0x20 behind an opcode at the offset's.
    control: usize,
    /// Where the zeros end that begin at the offset.
    zeros: usize,
}

/// The pieces of the least surprising reading of `within` the data.
pub(super) fn read<W: WalEntries>(data: &[u8], within: Range<usize>) -> Vec<Piece> {
    let data = &data[..within.end];
    let mut pass = Pass::over(data, within.start, W::LAYOUT, |body| {
        W::decode(body).is_ok()
    });
    for at in within.clone().rev() {
        pass.step(at);
    }
    // The last offset taken is the last end of a tear.
    let first = pass.tears[PAIR].0.last().map_or(0, |best| best.first);
    let pieces = pass.into_pieces();
    let mut read = Vec::with_capacity(pieces.from(first).count());
    read.extend(pieces.from(first));
    read
}

/// Where the entry at `at` ends, by its length.
fn end_of(data: &[u8], at: usize) -> Option<usize> {
    let prefix = data.get(at..)?.first_chunk::<4>()?;
    (at + 4).checked_add(u32::from_le_bytes(*prefix) as usize)
}

/// Where the row at `at` ends at the last when it is short.
fn short_end_of(data: &[u8], at: usize) -> Option<usize> {
    end_of(data, at)?.checked_sub(PAIR)
}

/// A piece that may begin at an offset: what the reading then pays, with the
/// first piece behind it.
type Supposed = (What, Best);

impl<'a> Pass<'a> {
    fn over(data: &'a [u8], start: usize, layout: Layout, is_entry: fn(&[u8]) -> bool) -> Self {
        #[cfg(test)]
        super::work::add(data.len() - start);
        let mut wanted = Vec::new();
        let mut last: [Vec<_>; PAIR] = Default::default();
        for at in start..data.len() {
            let header = layout.header_at(data, at);
            let end = header.and_then(|_| end_of(data, at));
            wanted.extend(end.filter(|&end| end <= data.len()));
            if let Some(last) = last.get_mut(layout.pairs_of(data, at)) {
                let add = header.filter(|&header| header == Header::Add);
                last.extend(add.and_then(|_| short_end_of(data, at)));
            }
        }
        wanted.sort_unstable();
        for last in &mut last {
            last.sort_unstable();
        }
        let mut pass = Self {
            data,
            layout,
            is_entry,
            pieces: Pieces::up_to(data.len()),
            wanted,
            behind: FxHashMap::default(),
            recent: VecDeque::new(),
            headers: Headers::default(),
            tears: Default::default(),
            shorts: Default::default(),
            last,
            control: data.len(),
            zeros: data.len(),
        };
        pass.push(data.len(), Best::default());
        pass
    }

    /// The pieces alone: the rest goes.
    fn into_pieces(self) -> Pieces {
        self.pieces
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
        if self.recent.len() == ROW {
            self.end_a_row();
        }
        let header = self.layout.header_at(self.data, at);
        let pairs = self.layout.pairs_of(self.data, at);
        let torn = at + self.layout.torn_at(self.data, at, self.control);
        let behind = header.and_then(|_| self.behind(at));
        let supposed = [
            behind.and_then(|behind| self.entry(at, pairs, behind)),
            header.and_then(|header| self.short(at, header, pairs)),
            self.tear(at, pairs, TEAR, torn.max(self.zeros)),
            self.tear(at, PAIR, NO_ENTRY, self.data.len()),
        ];
        // The first of the least.
        let least = supposed.into_iter().flatten();
        let least = least.min_by_key(|(_, best)| (best.cost, best.aside));
        if let Some(header) = header {
            self.headers.push(header, at);
        }
        if let Some((what, best)) = least {
            let first = self.pieces.add(at, what, best.first);
            self.push(at, Best { first, ..best });
        }
        if let Some(behind) = behind {
            self.pieces.release(behind.first);
        }
    }

    /// The best reading from where the entry at `at` ends, if there is one:
    /// held, for the caller to release.
    fn behind(&mut self, at: usize) -> Option<Best> {
        let end = end_of(self.data, at)?;
        let (best, headers) = self.behind.get_mut(&end)?;
        let best = *best;
        *headers -= 1;
        if *headers == 0 {
            self.behind.remove(&end);
        } else {
            self.pieces.hold(best.first);
        }
        Some(best)
    }

    /// The whole entry at `at`, and the best reading `behind` it.
    fn entry(&self, at: usize, pairs: usize, behind: Best) -> Option<Supposed> {
        let end = self.pieces.at(&behind);
        let body = &self.data[at + 4..end];
        if self.layout == Layout::Edges && body[0] == 1 {
            #[cfg(test)]
            super::work::add(end.min(self.control) - at);
            if self.control < end || !(self.is_entry)(body) {
                return None;
            }
        }
        let cost = behind.cost + self.headers.before(end, pairs);
        Some((What::Entry, Best { cost, ..behind }))
    }

    /// The row at `at`, with fewer pairs than it counts and something behind
    /// it: at the end of the data it is torn.
    fn short(&self, at: usize, header: Header, pairs: usize) -> Option<Supposed> {
        let ends = self.shorts.get(pairs).filter(|_| header == Header::Add)?;
        let mut best = ends.best(short_end_of(self.data, at)?, &self.pieces)?;
        best.cost += TEAR + self.headers.all(pairs);
        Some((What::Short, best))
    }

    /// The bytes from `at` on, up to `last` at most, set aside for `cost`.
    fn tear(&self, at: usize, pairs: usize, cost: i64, last: usize) -> Option<Supposed> {
        let mut best = self.tears[pairs].best(last, &self.pieces)?;
        best.cost += cost + self.headers.all(pairs);
        best.aside -= at;
        Some((What::Aside, best))
    }

    /// Takes `best` for the reading from `at` on, and lets a piece end
    /// there: it pays what that costs, less the headers that are not inside
    /// it ([`Headers::all`] of a piece adds them back).
    fn push(&mut self, at: usize, best: Best) {
        let entries = self.wanted.iter().rev().take_while(|&&end| end == at);
        let entries = entries.count();
        if entries > 0 {
            self.wanted.truncate(self.wanted.len() - entries);
            self.pieces.hold(best.first);
            self.behind.insert(at, (best, entries));
        }
        let end = |cost: i64, aside| Best {
            cost: best.cost - cost,
            aside,
            first: best.first,
        };
        let mut first = PAIR;
        if self.layout == Layout::Rows {
            first = 0;
            if at < self.data.len() {
                self.pieces.hold(best.first);
            }
            self.recent
                .push_back(end(self.headers.all(at % PAIR), best.aside));
        }
        for pairs in first..=PAIR {
            let end = end(self.headers.all(pairs), best.aside + at);
            self.tears[pairs].push(end, &mut self.pieces);
        }
    }

    /// Lets a short row end at the first of the recent offsets.
    fn end_a_row(&mut self) {
        let Some(end) = self.recent.pop_front() else {
            return;
        };
        let at = self.pieces.at(&end);
        // At the end of the data a row is torn, not short.
        if at == self.data.len() {
            return;
        }
        let (ends, last) = (&mut self.shorts[at % PAIR], &self.last[at % PAIR]);
        ends.push(end, &mut self.pieces);
        let further = ends.0.iter().nth_back(1).map(|end| self.pieces.at(end));
        let asks = last.get(last.partition_point(|&last| last < at));
        if asks.is_none_or(|&last| further.is_some_and(|further| last >= further)) {
            ends.0.pop();
            self.pieces.release(end.first);
        }
        self.pieces.release(end.first);
    }
}

#[cfg(test)]
#[path = "wal_reading_tests.rs"]
mod tests;
