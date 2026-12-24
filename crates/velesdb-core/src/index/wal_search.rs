//! Where an entry of a length-framed WAL starts, asked at the offsets of
//! what an earlier version wrote (`wal_replay`), in work that grows with
//! the log's length alone.
//!
//! A search asks it at every offset of an entry without a CRC. The answer
//! comes from the cheap facts first — a length the data holds, a known
//! opcode, a length and a count that agree with it
//! ([`WalEntries::may_be`]) — which end it at all but a few offsets. Only
//! then are the bytes of the entry read, its CRC last. Bytes may still be
//! made to pass for the beginnings of many long entries, one inside the
//! other. So what an offset answered is remembered, a run of entries is
//! walked once, and the bytes a search reads are counted: twice the log's
//! length for the whole of it, which no log a version of this crate wrote
//! needs. Behind that, only what the cheap facts tell alone still starts.

use rustc_hash::FxHashMap;

use super::super::CRC_FRAME;
use super::WalEntries;
use crate::storage::snapshot::crc32_hash;

/// A whole entry found in a WAL's bytes.
pub(super) struct Whole<E> {
    pub(super) entry: E,
    /// Where it ends: behind its CRC, or behind its body for one without.
    pub(super) end: usize,
    /// Whether it carries a CRC, which then holds.
    crc: bool,
}

/// What the length prefix at an offset declares, of the data there is.
pub(super) struct Declared<'a> {
    body: &'a [u8],
    pub(super) end: usize,
    crc: bool,
}

/// What `data` holds behind the length prefix at `pos`: `None` when too few
/// bytes are left for what it declares, or when no entry begins so.
pub(super) fn declared_at<W: WalEntries>(data: &[u8], pos: usize) -> Option<Declared<'_>> {
    let (prefix, behind) = data.get(pos..)?.split_first_chunk::<4>()?;
    let prefix = u32::from_le_bytes(*prefix);
    let crc = prefix & CRC_FRAME != 0;
    let len = (prefix & !CRC_FRAME) as usize;
    let end = if crc { len.checked_add(4)? } else { len };
    if end > behind.len() || !W::may_be(len, behind) {
        return None;
    }
    Some(Declared {
        body: &behind[..len],
        end: pos + 4 + end,
        crc,
    })
}

/// The whole entry at `pos`.
pub(super) fn whole_at<W: WalEntries>(data: &[u8], pos: usize) -> Option<Whole<W::Entry<'_>>> {
    read_whole::<W>(data, pos, &declared_at::<W>(data, pos)?)
}

fn read_whole<'a, W: WalEntries>(
    data: &'a [u8],
    pos: usize,
    declared: &Declared<'a>,
) -> Option<Whole<W::Entry<'a>>> {
    #[cfg(test)]
    work::add(declared.body.len());
    let entry = W::decode(declared.body).ok()?;
    if declared.crc {
        #[cfg(test)]
        work::add(declared.body.len());
        let (framed, crc) = data[pos..declared.end].split_last_chunk::<4>()?;
        if crc32_hash(framed).to_le_bytes() != *crc {
            return None;
        }
    }
    Some(Whole {
        entry,
        end: declared.end,
        crc: declared.crc,
    })
}

/// A search through a WAL's bytes. See the module documentation.
pub(super) struct Search<'a, W> {
    data: &'a [u8],
    /// What the offsets of the runs walked answered.
    known: FxHashMap<usize, bool>,
    /// The bytes the search may still read.
    left: usize,
    entries: std::marker::PhantomData<fn() -> W>,
}

impl<'a, W: WalEntries> Search<'a, W> {
    pub(super) fn of(data: &'a [u8]) -> Self {
        Self {
            data,
            known: FxHashMap::default(),
            left: data.len().saturating_mul(2),
            entries: std::marker::PhantomData,
        }
    }

    /// The first offset of `within` an entry starts at ([`Self::starts`]).
    pub(super) fn first_in(&mut self, mut within: std::ops::Range<usize>) -> Option<usize> {
        within.find(|&at| self.starts(at))
    }

    /// Whether an entry starts at `at`: one with a CRC, one whose own bytes
    /// tell it ([`WalEntries::stands_out`]), or one behind which such an
    /// entry, or the end of the data, follows entry by entry.
    fn starts(&mut self, at: usize) -> bool {
        let mut pos = at;
        let mut walked = Vec::new();
        let answer = loop {
            if let Some(&known) = self.known.get(&pos) {
                break known;
            }
            let Some(whole) = self.entry_at(pos) else {
                break W::opens_overstated(self.data.get(pos..).unwrap_or_default());
            };
            walked.push(pos);
            if whole.crc || W::stands_out(&whole.entry) || whole.end == self.data.len() {
                break true;
            }
            pos = whole.end;
        };
        self.known
            .extend(walked.into_iter().map(|pos| (pos, answer)));
        answer
    }

    /// [`whole_at`] within what the search may read.
    fn entry_at(&mut self, pos: usize) -> Option<Whole<W::Entry<'a>>> {
        let declared = declared_at::<W>(self.data, pos)?;
        self.left = self.left.checked_sub(declared.body.len())?;
        read_whole::<W>(self.data, pos, &declared)
    }
}

/// The bytes the replays of this thread decoded or hashed, and the entries
/// they walked, for the test that holds them to the length of the log.
#[cfg(test)]
pub(crate) mod work {
    thread_local! {
        static DONE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(crate) fn add(bytes: usize) {
        DONE.with(|done| done.set(done.get() + bytes + 1));
    }

    /// What `replay` costs.
    pub(crate) fn of(replay: impl FnOnce()) -> usize {
        DONE.with(|done| done.set(0));
        replay();
        DONE.with(std::cell::Cell::get)
    }
}
