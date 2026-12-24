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

/// What the entries that follow one another from an offset on come to: how
/// much they say for an entry starting there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Run {
    /// No entry is there, or bytes that are none follow it.
    Nowhere,
    /// Entries, then bytes that may be another one, torn.
    ToATear,
    /// An entry that no other bytes are, at the offset or behind entries
    /// that start there; or such entries up to the end of the data.
    Told,
}

/// A search through a WAL's bytes. See the module documentation.
pub(super) struct Search<'a, W> {
    data: &'a [u8],
    /// What the offsets of the runs walked answered.
    known: FxHashMap<usize, Run>,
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

    /// The first offset of `within` whose run comes to `run`, or to more;
    /// `run` is more than [`Run::Nowhere`].
    pub(super) fn first_in(
        &mut self,
        mut within: std::ops::Range<usize>,
        run: Run,
    ) -> Option<usize> {
        within.find(|&at| self.may_start(at) && self.run_from(at) >= run)
    }

    /// Whether a run may start at `pos`, from the cheap facts alone: nearly
    /// every offset of an entry ends here, with nothing looked up of it.
    fn may_start(&self, pos: usize) -> bool {
        declared_at::<W>(self.data, pos).is_some()
            || W::opens_overstated(self.data.get(pos..).unwrap_or_default())
    }

    /// What the run of entries from `at` on comes to. An entry with a CRC is
    /// told, and one whose own bytes tell it ([`WalEntries::stands_out`]).
    fn run_from(&mut self, at: usize) -> Run {
        #[cfg(test)]
        work::add(0);
        let mut pos = at;
        let mut walked = Vec::new();
        let answer = loop {
            if let Some(&known) = self.known.get(&pos) {
                break known;
            }
            let Some(whole) = self.entry_at(pos) else {
                break self.behind_the_last(pos, !walked.is_empty());
            };
            walked.push(pos);
            if whole.crc || W::stands_out(&whole.entry) || whole.end == self.data.len() {
                break Run::Told;
            }
            pos = whole.end;
        };
        self.known
            .extend(walked.into_iter().map(|pos| (pos, answer)));
        answer
    }

    /// What a run comes to that ends at `pos`, where no whole entry is,
    /// `run` telling whether an entry is before it.
    fn behind_the_last(&self, pos: usize, run: bool) -> Run {
        if W::opens_overstated(self.data.get(pos..).unwrap_or_default()) {
            return Run::Told;
        }
        if run && self.may_be_torn(pos) {
            return Run::ToATear;
        }
        Run::Nowhere
    }

    /// Whether a whole entry is at `pos`, and what is behind it can be behind
    /// one: the end of the data, another entry, or a torn one. A torn entry
    /// that the bytes behind it complete ends anywhere in those.
    pub(super) fn is_whole(&mut self, pos: usize) -> bool {
        let end = self.entry_at(pos).map(|whole| whole.end);
        end.is_some_and(|end| self.run_from(end) != Run::Nowhere || self.may_be_torn(end))
    }

    /// Whether `pos` may be where an entry was torn: an entry may begin
    /// there, or, a part of its length prefix being all that is left of it,
    /// another within the four bytes behind it.
    fn may_be_torn(&self, pos: usize) -> bool {
        (pos..=pos + 4).any(|at| self.may_begin(at))
    }

    /// Whether the bytes at `pos` may be the first ones of an entry: a
    /// length prefix with an opcode it can go with, or fewer.
    fn may_begin(&self, pos: usize) -> bool {
        let rest = self.data.get(pos..).unwrap_or_default();
        rest.split_first_chunk::<4>()
            .is_none_or(|(prefix, behind)| {
                let len = (u32::from_le_bytes(*prefix) & !CRC_FRAME) as usize;
                W::may_be(len, &behind[..behind.len().min(1)])
            })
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
#[path = "wal_work_hooks.rs"]
pub(crate) mod work;
