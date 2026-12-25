//! What an open reads of a length-framed WAL, and what it leaves in the
//! file: the one replay rule of the edge, BM25 and sparse WALs.
//!
//! A frame this version writes carries a CRC, and this version cuts a torn
//! tail before it appends: its frames are followed by nothing but whole
//! frames. A frame that fails its CRC is a torn tail at the end of the
//! file, and corruption anywhere else ([`NotAnEntry`]).
//!
//! 8.2.0 wrote its frames without a CRC, and never cut a torn tail: its
//! next session, or the write after one it refused, appended behind the
//! bytes that had reached the file. A torn frame with acknowledged entries
//! behind it is a normal state of its files, and never corruption. Its
//! whole entries, one behind the other, are read as they are (`legacy`);
//! where one of them is torn, or hides another, the least surprising
//! reading of the bytes is (`reading`). A torn frame of 8.2.0 has no frame
//! with a CRC behind it: the open that finds it takes it out of the file.
//!
//! What 8.2.0 left ends where a frame of this version begins
//! ([`ours_from`]), and is read as if the file ended there: the open that
//! let this version append behind it read those bytes and no others, and the
//! next must read the same of them.
//!
//! What such a reading keeps is written back with CRCs, so that no later
//! open, whatever is appended or torn behind it, decides again
//! ([`WalTail::keep_what_was_read`]). A log whose entries are all read as
//! they are is not written again; a torn tail behind them is cut.
//!
//! A text can hold the bytes of any entry, so of the BM25 WAL no reading is
//! chosen: it has a remedy of its own (`bm25_persistence_wal`).

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use super::super::wal_appender::WalTail;
use super::{cut_wal_to, frame, CRC_FRAME};
use crate::error::{Error, Result};
use crate::storage::quarantine::keep_bytes_beside;
use crate::storage::snapshot::crc32_hash;

#[path = "wal_legacy.rs"]
mod legacy;
#[path = "wal_reading.rs"]
mod reading;
#[cfg(test)]
#[path = "wal_work_hooks.rs"]
pub(crate) mod work;

pub(crate) use legacy::Layout;
use legacy::{CERTAIN, PAIR};
use reading::{Piece, What};

/// The entries of one WAL: how its replay reads and applies them.
pub(crate) trait WalEntries {
    /// A decoded entry.
    type Entry;

    /// What the entries look like, as bytes.
    const LAYOUT: Layout;

    /// The entry `body` is — its opcode, then what the opcode carries — or
    /// why it is none.
    fn decode(body: &[u8]) -> std::result::Result<Self::Entry, String>;

    /// Applies `entry`.
    fn apply(&mut self, entry: Self::Entry);
}

/// What a replay made of a WAL's bytes.
#[must_use = "what the replay could not read is still in the file"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Replayed<'a> {
    /// Entries applied.
    pub(crate) entries: u64,
    /// The bytes to leave in the file: the next replay reads the same
    /// entries of them.
    pub(crate) kept: Cow<'a, [u8]>,
    /// The bytes it could not read.
    pub(crate) aside: Vec<u8>,
}

impl Replayed<'_> {
    /// `data` set aside whole.
    pub(crate) fn nothing_of(data: &[u8]) -> Self {
        Self {
            entries: 0,
            kept: Cow::Borrowed(&[]),
            aside: data.to_vec(),
        }
    }
}

/// A frame with a CRC found in a WAL's bytes, whole by its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    /// Where its body is in the data.
    pub(crate) body: Range<usize>,
    /// Where it ends, behind its CRC.
    pub(crate) end: usize,
    /// Whether its CRC is that of its bytes.
    pub(crate) holds: bool,
}

/// The frame with a CRC at `pos`, or `None` when what is there carries none,
/// or too few bytes are left for its prefix, its body or its CRC.
pub(crate) fn frame_at(data: &[u8], pos: usize) -> Option<Frame> {
    let prefix = data.get(pos..pos.checked_add(4)?)?;
    let declared = u32::from_le_bytes(prefix.try_into().ok()?);
    if declared & CRC_FRAME == 0 {
        return None;
    }
    let body = pos + 4..(pos + 4).checked_add((declared & !CRC_FRAME) as usize)?;
    let end = body.end.checked_add(4)?;
    let crc = data.get(body.end..end)?;
    let holds = crc == crc32_hash(&data[pos..body.end]).to_le_bytes();
    Some(Frame { body, end, holds })
}

/// Whether `frame`, which carries a CRC and is no entry, is a torn tail:
/// its bytes are zeros from some offset to the end of the data
/// ([`ends_in_zeros`]), or it is the last frame of the data and fails its
/// CRC — what a crash leaves of an append whose bytes did not all reach the
/// disk.
fn torn(data: &[u8], pos: usize, frame: &Frame, context: &str) -> bool {
    if ends_in_zeros(data, pos, frame.end, context) {
        return true;
    }
    let last_and_broken = !frame.holds && frame.end == data.len();
    if last_and_broken {
        tracing::warn!(
            "{context} ends, from offset {pos}, in a frame that fails its CRC: a torn tail"
        );
    }
    last_and_broken
}

/// Whether, from some offset before `end`, the end of the frame at `pos`,
/// the data is zero bytes to its end (logged at `warn`): the frame is the
/// last, or the frames after it are zeros too. That is what a crash leaves
/// of an append whose length prefix reached the disk before all its bytes
/// did, and of the zeros a file system gives the bytes a crash kept from
/// it.
fn ends_in_zeros(data: &[u8], pos: usize, end: usize, context: &str) -> bool {
    let zeros_from = data
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |last| last + 1);
    let torn = zeros_from < end;
    if torn {
        tracing::warn!(
            "{context} ends, from offset {pos}, in an entry it cannot read whose bytes are \
             zeros from offset {} to the end: a torn tail",
            zeros_from.max(pos)
        );
    }
    torn
}

/// A frame with a CRC that is no entry of its WAL: corruption, not a torn
/// tail ([`replay_frames`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotAnEntry {
    /// Where the frame begins: its length prefix.
    pub(crate) offset: usize,
    /// Why its body is no entry.
    pub(crate) why: String,
}

impl NotAnEntry {
    /// What an open says of it: the file, the offset and why.
    pub(crate) fn describe(&self, context: &str, wal_path: &Path) -> String {
        format!(
            "{context} {}: what is at offset {} is no entry ({}), and no torn tail either: \
             an append cut short leaves the last entry of the file short, or ending it in \
             zero bytes. The open neither cuts nor skips it or the entries after it",
            wal_path.display(),
            self.offset,
            self.why
        )
    }
}

/// Replays the frames of `data`, a WAL's bytes, from `start` into `wal`:
/// the one replay rule of the edge, BM25 and sparse WALs.
///
/// - A frame with a CRC that is cut short at the end of the data, or that
///   is no entry and whose bytes are zeros from some offset to the end of
///   the data, or that is the last frame and fails its CRC, is a torn tail:
///   the replay stops before it.
/// - Any other frame with a CRC that is no entry is corruption, as is one
///   whose length prefix declares more bytes than the file holds with a whole
///   frame of this version behind it: an entry after it may be acknowledged.
///   The replay stops with [`NotAnEntry`], and each WAL's open says what
///   follows. No append of one frame that a crash cuts short leaves this; one
///   of several can, if the disk loses power having written its last sectors
///   and not the first.
/// - What 8.2.0 tore is set aside, and the entries behind it are read
///   (module documentation). It is a torn tail when no entry begins behind
///   it.
///
/// Nothing is applied before it is decided what is read.
///
/// `STORAGE_FORMAT`, "Torn tail vs mid-stream corruption", states it.
pub(crate) fn replay_frames<'a, W: WalEntries>(
    data: &'a [u8],
    start: usize,
    context: &str,
    wal: &mut W,
) -> std::result::Result<Replayed<'a>, NotAnEntry> {
    let mut read = Read::<W> {
        data,
        context,
        entries: Vec::new(),
        aside: Vec::new(),
        chosen: false,
        legacy_to: start,
    };
    let mut at = start;
    while at < data.len() {
        at = match read.entry_at(at) {
            Some((entry, end)) => {
                let what = What::Entry;
                read.entries.push((entry, Piece { what, at, end }));
                end
            }
            None => read.no_entry_at(at)?,
        };
    }
    let replayed = Replayed {
        entries: read.entries.len() as u64,
        kept: read.kept(start)?,
        aside: read
            .aside
            .iter()
            .flat_map(|gone| &data[gone.clone()])
            .copied()
            .collect(),
    };
    for (entry, _) in read.entries {
        wal.apply(entry);
    }
    Ok(replayed)
}

fn carries_crc(data: &[u8], at: usize) -> bool {
    let high = data.get(at + 3);
    high.is_some_and(|high| high & (CRC_FRAME >> 24) as u8 != 0)
}

/// The first offset from `from` on where a frame of this version begins: one
/// that begins as an entry does, and whose CRC holds; or the end of the data.
fn ours_from(layout: Layout, data: &[u8], from: usize) -> usize {
    let holds = |frame: Frame| {
        #[cfg(test)]
        work::add(frame.body.len());
        frame.holds
    };
    let ours = |&at: &usize| {
        carries_crc(data, at)
            && layout.begins_with_a_crc(data, at)
            && frame_at(data, at).is_some_and(holds)
    };
    let found = (from..data.len()).find(ours).unwrap_or(data.len());
    #[cfg(test)]
    work::add(found.saturating_sub(from));
    found
}

/// What a replay has read of `data` so far.
struct Read<'a, 'c, W: WalEntries> {
    data: &'a [u8],
    context: &'c str,
    /// The entries, and where each is.
    entries: Vec<(W::Entry, Piece)>,
    aside: Vec<Range<usize>>,
    /// Whether a reading was chosen.
    chosen: bool,
    /// Where the bytes end that 8.2.0 may have left, of those read last
    /// ([`Self::legacy`]).
    legacy_to: usize,
}

impl<'a, W: WalEntries> Read<'a, '_, W> {
    /// The data up to where the next frame of this version begins behind
    /// `at`: all that tells what 8.2.0 left at `at`.
    fn legacy(&mut self, at: usize) -> &'a [u8] {
        if at >= self.legacy_to {
            self.legacy_to = ours_from(W::LAYOUT, self.data, at + 1);
        }
        &self.data[..self.legacy_to]
    }

    /// The entry at `at` that is certain, and where its frame ends: its CRC
    /// holds, or 8.2.0 wrote it and it is plain.
    fn entry_at(&mut self, at: usize) -> Option<(W::Entry, usize)> {
        if let Some(frame) = frame_at(self.data, at).filter(|frame| frame.holds) {
            #[cfg(test)]
            work::add(frame.body.len());
            return Some((W::decode(&self.data[frame.body]).ok()?, frame.end));
        }
        let data = self.legacy(at);
        if carries_crc(data, at) {
            return None;
        }
        legacy::plain_at::<W>(data, at)
    }

    /// Reads on from `at`, where no entry is certain; to where.
    fn no_entry_at(&mut self, at: usize) -> std::result::Result<usize, NotAnEntry> {
        let data = self.legacy(at);
        let goes_on = self.legacy_goes_on(data, at);
        let frame = frame_at(self.data, at).filter(|frame| frame.holds || !goes_on);
        if frame.is_none() && goes_on {
            return self.choose(data, at);
        }
        if let Some(why) = self.corrupt(at, frame.as_ref()) {
            if self.may_be_two(data, at) {
                // Both torn, and more behind them, with no whole header.
                return self.choose(data, at);
            }
            return Err(NotAnEntry { offset: at, why });
        }
        tracing::warn!(
            "{} cannot be read from offset {at} on: a torn tail",
            self.context
        );
        self.aside.push(at..self.data.len());
        Ok(self.data.len())
    }

    /// Why what is at `at`, a frame of this version or none, is no torn tail,
    /// if it is none.
    fn corrupt(&self, at: usize, frame: Option<&Frame>) -> Option<String> {
        let ours_behind = self.legacy_to < self.data.len();
        let Some(frame) = frame else {
            return ours_behind.then(|| {
                "it declares more bytes than the file holds, and a whole entry is behind it"
                    .to_owned()
            });
        };
        if !ours_behind && torn(self.data, at, frame, self.context) {
            return None;
        }
        let why = W::decode(&self.data[frame.body.clone()]).err();
        Some(
            why.filter(|_| frame.holds)
                .unwrap_or_else(|| "a frame whose CRC is not the CRC of its bytes".to_owned()),
        )
    }

    /// Whether what is at `at` is what 8.2.0 left, with an entry behind the
    /// torn one or with bytes that are not one torn entry. `data` ends where
    /// what it left does ([`Self::legacy`]).
    fn legacy_goes_on(&self, data: &[u8], at: usize) -> bool {
        let layout = W::LAYOUT;
        let behind = at + 1..data.len();
        let last = self.entries.last().map(|(_, last)| last.at);
        if carries_crc(data, at) {
            // Bytes of 8.2.0 can look so where an entry is torn: they begin no
            // frame of this version, or one that two entries may look like.
            let begins = layout.begins_with_a_crc(data, at) && !self.may_be_two(data, at);
            return !self.is_behind_ours() && !begins && layout.header_in(data, behind, PAIR);
        }
        // This version cuts a torn tail before it appends: bytes that are no
        // entry in front of a frame of its own are none.
        // The last entry read may be a torn row that a removal completes.
        let last = last.filter(|&last| !carries_crc(data, last));
        data.len() < self.data.len()
            || layout.header_in(data, behind, PAIR)
            || last.is_some_and(|last| layout.header_in(data, last + 1..at, PAIR))
            || !layout.may_be_a_tail(data, at)
    }

    /// Whether the entry read last is a frame with a CRC: behind one 8.2.0
    /// left nothing.
    fn is_behind_ours(&self) -> bool {
        let last = self.entries.last();
        last.is_some_and(|(_, last)| carries_crc(self.data, last.at))
    }

    /// Whether what is at `at` may be two entries of 8.2.0
    /// ([`Layout::may_be_two_of_8_2_0`]). Between frames of this version it is
    /// a damaged one: the open that let the next be appended took out what
    /// 8.2.0 had left torn.
    fn may_be_two(&self, data: &[u8], at: usize) -> bool {
        data.len() == self.data.len()
            && !self.is_behind_ours()
            && W::LAYOUT.may_be_two_of_8_2_0(data, at)
    }

    /// Reads what 8.2.0 left from about `at` on, up to the next offset that
    /// is certain (`legacy`) or the end of `data` ([`Self::legacy`]); to
    /// where. Of texts, none is.
    fn choose(&mut self, data: &[u8], at: usize) -> std::result::Result<usize, NotAnEntry> {
        if W::LAYOUT == Layout::Texts {
            let why = "an entry an earlier version left torn, or that holds the bytes of \
                       another, has others behind it"
                .to_owned();
            return Err(NotAnEntry { offset: at, why });
        }
        self.chosen = true;
        let legacy = |piece: &Piece| !carries_crc(data, piece.at);
        let before = self.entries.iter().rev().take(CERTAIN);
        let again = before.take_while(|(_, piece)| legacy(piece)).count();
        let again = self.entries.split_off(self.entries.len() - again);
        let from = again.first().map_or(at, |(_, piece)| piece.at);
        let to = legacy::next_certain::<W>(data, at);
        let mut aside = 0;
        for piece in reading::read::<W>(data, from..to) {
            let entry =
                (piece.what != What::Aside).then(|| W::decode(&legacy::body_of(data, piece)).ok());
            if let Some(entry) = entry.flatten() {
                self.entries.push((entry, piece));
            } else {
                aside += piece.range().len();
                self.aside.push(piece.range());
            }
        }
        tracing::warn!(
            "{} holds torn entries of an earlier version between offsets {from} and {to}: \
             {aside} bytes are no entry, the entries around them are read",
            self.context
        );
        Ok(to)
    }

    /// The bytes to leave in the file: those there are but for a torn tail,
    /// or, a reading chosen, the bytes before `start` and the entries, each
    /// with a CRC.
    fn kept(&self, start: usize) -> std::result::Result<Cow<'a, [u8]>, NotAnEntry> {
        let data = self.data;
        if !self.chosen {
            let end = self.aside.first().map_or(data.len(), |tail| tail.start);
            return Ok(Cow::Borrowed(&data[..end]));
        }
        let mut kept = data[..start].to_vec();
        for &(_, piece) in &self.entries {
            if carries_crc(data, piece.at) {
                kept.extend_from_slice(&data[piece.range()]);
                continue;
            }
            let framed = frame(&legacy::body_of(data, piece));
            let offset = piece.at;
            kept.extend(framed.map_err(|why| NotAnEntry { offset, why })?);
        }
        Ok(Cow::Owned(kept))
    }
}

/// The id an entry body holds after its opcode — `rest`, exactly 8 bytes,
/// little-endian — or why it is no such entry.
pub(crate) fn id_entry(rest: &[u8]) -> std::result::Result<u64, String> {
    <[u8; 8]>::try_from(rest)
        .map(u64::from_le_bytes)
        .map_err(|_| format!("an id entry of {} bytes, not 8", rest.len()))
}

impl WalTail<'_> {
    /// Leaves in the WAL at `wal_path` what its replay read of it, and
    /// nothing else: `data` is the file's bytes, `replayed` what
    /// [`replay_frames`] made of them. A file read whole is not touched.
    ///
    /// An open that left bytes it cannot read in the file would have every
    /// later append written behind them. They are the only copy of whatever
    /// they were, so they are first kept beside the file, durably, in
    /// `<file name>.unreadable-<unix milliseconds>`
    /// ([`keep_bytes_beside`]); then a torn tail is cut off, or, with a torn
    /// frame before the last entry, the file is replaced whole by its
    /// readable entries.
    ///
    /// What was remembered of the file is forgotten: it ends where its
    /// acknowledged entries do.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Index`] if the bytes cannot be kept — nothing is
    /// cut then — or if the cut, or the replacement, fails. The open fails
    /// either way: a file that still holds them takes no append.
    pub(crate) fn keep_what_was_read(
        &mut self,
        wal_path: &Path,
        data: &[u8],
        replayed: &Replayed<'_>,
        context: &str,
    ) -> Result<()> {
        let (read, unreadable) = (&replayed.kept, &replayed.aside);
        if let Cow::Borrowed(read) = read {
            truncate_torn_tail(wal_path, read.len(), data, context)?;
            self.emptied(wal_path);
            return Ok(());
        }
        let kept = match unreadable.as_slice() {
            [] => String::new(),
            _ => keep_unreadable(wal_path, unreadable, context)?
                .display()
                .to_string(),
        };
        if let Err(error) = crate::storage::atomic_write::atomic_write(wal_path, read) {
            self.directory_not_synced(wal_path);
            return Err(Error::Index(format!(
                "{context} holds {} bytes its replay cannot read, kept in {kept:?}, and could \
                 not be rewritten without them ({error})",
                unreadable.len()
            )));
        }
        self.replaced(wal_path);
        tracing::warn!(
            kept = %kept,
            cut_bytes = unreadable.len(),
            kept_bytes = read.len(),
            "{context} rewritten without the bytes its replay could not read; they are kept"
        );
        Ok(())
    }
}

/// Keeps `unreadable`, bytes of the WAL at `wal_path`, beside it.
fn keep_unreadable(
    wal_path: &Path,
    unreadable: &[u8],
    context: &str,
) -> Result<std::path::PathBuf> {
    keep_bytes_beside(wal_path, unreadable).map_err(|e| {
        Error::Index(format!(
            "{context} holds {} bytes its replay cannot read, and they could not be kept \
             beside it ({e}): nothing was cut",
            unreadable.len()
        ))
    })
}

/// Cuts the WAL at `wal_path` where its replay stopped: `data` is what the
/// replay read of the file, `good_len` the end of the last entry it read
/// whole. A file read to its end is not touched
/// ([`WalTail::keep_what_was_read`]).
///
/// The caller holds the WAL's append lock: no append lands between the
/// read of `data` and the cut.
pub(super) fn truncate_torn_tail(
    wal_path: &Path,
    good_len: usize,
    data: &[u8],
    context: &str,
) -> Result<()> {
    let Some(unreadable) = data.get(good_len..).filter(|rest| !rest.is_empty()) else {
        return Ok(());
    };
    let kept = keep_unreadable(wal_path, unreadable, context)?;
    #[cfg(test)]
    let cut =
        super::fault::cut(context).and_then(|()| cut_wal_to(wal_path, good_len as u64, context));
    #[cfg(not(test))]
    let cut = cut_wal_to(wal_path, good_len as u64, context);
    cut.map_err(|e| {
        Error::Index(format!(
            "{context} holds {} bytes its replay cannot read, kept in {}, and could not be \
             cut back to {good_len} bytes ({e})",
            unreadable.len(),
            kept.display()
        ))
    })?;
    tracing::warn!(
        kept = %kept.display(),
        cut_bytes = unreadable.len(),
        kept_bytes = good_len,
        "{context} cut where its replay stopped; the bytes it could not read are kept"
    );
    Ok(())
}
