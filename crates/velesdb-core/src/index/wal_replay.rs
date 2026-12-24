//! What an open reads of a length-framed WAL, and what it leaves in the
//! file: the one replay rule of the edge, BM25 and sparse WALs.
//!
//! # A frame with a CRC, and one without
//!
//! A frame this version writes carries a CRC, and this version cuts a torn
//! tail before it appends: its frames are followed by nothing but whole
//! frames. A frame that fails its CRC is a torn tail at the end of the
//! file, and corruption anywhere else ([`NotAnEntry`]).
//!
//! 8.2.0 wrote its frames without a CRC, and never cut a torn tail: its
//! next session, or the write after one it refused, appended behind the
//! bytes that had reached the file. A torn frame with acknowledged entries
//! behind it is a normal state of its files. A frame without a CRC is
//! therefore never corruption: one that cannot be read is skipped to where
//! the next entry starts, and the open goes on ([`Read::Torn`]). What is
//! skipped is kept beside the file and taken out of it
//! ([`WalTail::keep_what_was_read`]).
//!
//! # Where the next entry starts
//!
//! At the first offset that holds a whole entry ([`Search`]). An entry that
//! adds something is told from other bytes by its own: its length prefix,
//! its opcode, and a content of exactly that length that decodes. An entry
//! that removes an id is told by five bytes only, which another entry can
//! hold; it counts by what is behind it ([`Run`]): one that adds something,
//! or the end of the data, or another tear where the frame searched is not
//! whole itself, or is one that nothing can follow
//! ([`Search::is_whole`]).
//!
//! A torn frame can also decode, with the entries behind it as its own
//! bytes. So an entry without a CRC is read only if no other starts within
//! it. No whole one is refused for that where the content cannot hold an
//! entry: an edge is JSON, which holds no byte below 0x20, and the pairs of
//! a sparse vector would have to agree on 72 bits. A text can, and the BM25
//! WAL has a remedy of its own (`bm25_persistence_wal`).

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use super::super::wal_appender::WalTail;
use super::{cut_wal_to, CRC_FRAME};
use crate::error::{Error, Result};
use crate::storage::quarantine::keep_bytes_beside;
use crate::storage::snapshot::crc32_hash;

#[path = "wal_search.rs"]
mod search;

#[cfg(test)]
pub(crate) use search::work;
use search::{declared_at, whole_at, Run, Search, Whole};

/// The entries of one WAL: how its replay reads and applies them.
pub(crate) trait WalEntries {
    /// A decoded entry.
    type Entry<'a>;

    /// Whether an entry of `len` bytes can begin as `bytes` do, which may
    /// be fewer or go on behind it: `false` where its opcode is unknown, or
    /// its length, or a length or a count it holds, is not that of an entry
    /// of its opcode. Looks at the first few bytes only.
    fn may_be(len: usize, bytes: &[u8]) -> bool;

    /// The entry `body` is — its opcode, then what the opcode carries — or
    /// why it is none.
    fn decode(body: &[u8]) -> std::result::Result<Self::Entry<'_>, String>;

    /// Whether the bytes of `entry` tell it from any other bytes, whatever
    /// is behind it.
    fn stands_out(entry: &Self::Entry<'_>) -> bool;

    /// Whether `bytes`, those of the data from some offset on, open with an
    /// entry without a CRC that stands out and declares more than the data
    /// holds: `false` unless the WAL has such entries.
    fn opens_overstated(_bytes: &[u8]) -> bool {
        false
    }

    /// The entry `body` is, holding less than it declares: `None` unless
    /// the WAL has such entries.
    fn decode_overstated(_body: &[u8]) -> Option<Self::Entry<'_>> {
        None
    }

    /// Applies `entry`.
    fn apply(&mut self, entry: Self::Entry<'_>);
}

/// What a replay made of a WAL's bytes.
#[must_use = "what the replay could not read is still in the file"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Replayed<'a> {
    /// Entries applied.
    pub(crate) entries: u64,
    /// The bytes it read, all of them: the next replay reads the same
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

    /// Whether what it could not read of `data` is a torn tail, and no
    /// torn entry with others behind it.
    pub(crate) fn read_up_to_a_tail(&self, data: &[u8]) -> bool {
        data.starts_with(&self.kept)
    }
}

/// A frame found in a WAL's bytes, whole by its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    /// Where its body is in the data.
    pub(crate) body: Range<usize>,
    /// Where it ends: behind its CRC, or behind its body for a frame
    /// 8.2.0 wrote.
    pub(crate) end: usize,
    /// Its CRC against its bytes; `None` for a frame that carries none.
    pub(crate) crc: Option<bool>,
}

/// The frame at `pos`, or `None` when too few bytes are left for a length
/// prefix, or for the body and the CRC the prefix declares.
pub(crate) fn frame_at(data: &[u8], pos: usize) -> Option<Frame> {
    let prefix = data.get(pos..pos.checked_add(4)?)?;
    let declared = u32::from_le_bytes(prefix.try_into().ok()?);
    let body = pos + 4..(pos + 4).checked_add((declared & !CRC_FRAME) as usize)?;
    if declared & CRC_FRAME == 0 {
        return (body.end <= data.len()).then_some(Frame {
            end: body.end,
            body,
            crc: None,
        });
    }
    let end = body.end.checked_add(4)?;
    let crc = data.get(body.end..end)?;
    let holds = crc == crc32_hash(&data[pos..body.end]).to_le_bytes();
    Some(Frame {
        body,
        end,
        crc: Some(holds),
    })
}

/// What a replay finds at an offset.
enum Read<E> {
    /// An entry, ending at `end`.
    Entry { entry: E, end: usize },
    /// A frame 8.2.0 left torn: the entry behind it starts at `resumes`.
    Torn { resumes: usize },
    /// A torn tail: nothing behind it can be read.
    Tail,
    /// A frame with a CRC that no crash leaves, and why it is no entry.
    Corrupt(String),
}

fn read_at<'a, W: WalEntries>(
    data: &'a [u8],
    pos: usize,
    search: &mut Search<'a, W>,
    context: &str,
) -> Read<W::Entry<'a>> {
    let carries_crc = data
        .get(pos + 3)
        .is_some_and(|high| high & (CRC_FRAME >> 24) as u8 != 0);
    if !carries_crc {
        return read_without_crc(data, pos, search);
    }
    if let Some(Whole { entry, end, .. }) = whole_at::<W>(data, pos) {
        return Read::Entry { entry, end };
    }
    // One to three bytes of a prefix 8.2.0 left, read with the first bytes
    // of the entry behind them.
    if let Some(resumes) = search.first_in(pos + 1..pos + 4, Run::ToATear) {
        return Read::Torn { resumes };
    }
    let Some(frame) = frame_at(data, pos) else {
        return Read::Tail;
    };
    if torn(data, pos, &frame, context) {
        return Read::Tail;
    }
    Read::Corrupt(match frame.crc {
        Some(false) => "a frame whose CRC is not the CRC of its bytes".to_owned(),
        _ => W::decode(&data[frame.body]).err().unwrap_or_default(),
    })
}

/// [`read_at`] for a frame 8.2.0 wrote (module documentation). The search
/// within it comes before its bytes are read: a frame another entry starts
/// in costs what is in front of that entry, not all it declares.
fn read_without_crc<'a, W: WalEntries>(
    data: &'a [u8],
    pos: usize,
    search: &mut Search<'a, W>,
) -> Read<W::Entry<'a>> {
    let end = declared_at::<W>(data, pos).map_or(data.len(), |declared| declared.end);
    let told = search.first_in(pos + 1..end, Run::Told);
    let to_a_tear = search.first_in(pos + 1..told.unwrap_or(end), Run::ToATear);
    let within = match to_a_tear {
        Some(at) if !search.is_whole(pos) => Some(at),
        _ => told,
    };
    if let Some(resumes) = within {
        return up_to::<W>(data, pos, resumes);
    }
    if let Some(Whole { entry, end, .. }) = whole_at::<W>(data, pos) {
        return Read::Entry { entry, end };
    }
    match search.first_in(end..data.len(), Run::ToATear) {
        Some(resumes) => up_to::<W>(data, pos, resumes),
        None => Read::Tail,
    }
}

/// The frame at `pos` when the next entry starts at `resumes`: one that
/// declares more than it holds, or a torn one.
fn up_to<W: WalEntries>(data: &[u8], pos: usize, resumes: usize) -> Read<W::Entry<'_>> {
    match data.get(pos + 4..resumes).and_then(W::decode_overstated) {
        Some(entry) => Read::Entry {
            entry,
            end: resumes,
        },
        None => Read::Torn { resumes },
    }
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
    let last_and_broken = frame.crc == Some(false) && frame.end == data.len();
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

/// A whole frame with a CRC that is no entry of its WAL: corruption, not a
/// torn tail ([`replay_frames`]).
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
            "{context} {}: the entry at offset {} is whole and is no entry ({}); a crash \
             leaves only the last entry of a file short, or ending the file in zero bytes, \
             so the open neither cuts nor skips it or the entries after it",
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
///   the replay stops before it. A length prefix damaged into declaring
///   more bytes than the file holds reads the same way.
/// - Any other whole frame with a CRC that is no entry is corruption: no
///   crash leaves it, and an entry after it may be acknowledged. The replay
///   stops with [`NotAnEntry`], and each WAL's open says what follows.
/// - A frame without a CRC — 8.2.0's — that is no entry is skipped, up to
///   the entry behind it, or is a torn tail when there is none (module
///   documentation).
///
/// Nothing is applied before it is decided what is read. What a replay sets
/// aside changes what is behind the entries it keeps, and that is what tells
/// some of them; so it is decided again on the bytes that are kept, until
/// they are read whole. They are what the open leaves in the file: the next
/// one reads the same entries.
///
/// `STORAGE_FORMAT`, "Torn tail vs mid-stream corruption", states it.
pub(crate) fn replay_frames<'a, W: WalEntries>(
    data: &'a [u8],
    start: usize,
    context: &str,
    wal: &mut W,
) -> std::result::Result<Replayed<'a>, NotAnEntry> {
    let mut kept = Cow::Borrowed(data);
    let mut aside = Vec::new();
    loop {
        let Decided { entries, unread } = decide::<W>(&kept, start, context)?;
        if unread.is_empty() {
            let applied = entries.len() as u64;
            for entry in entries {
                wal.apply(entry);
            }
            return Ok(Replayed {
                entries: applied,
                kept,
                aside,
            });
        }
        drop(entries);
        let (read, set_aside) = split(&kept, &unread);
        aside.extend(set_aside);
        kept = Cow::Owned(read);
    }
}

/// What one pass over a WAL's bytes reads of them.
struct Decided<E> {
    entries: Vec<E>,
    /// What is no entry: the torn frames, each up to the entry behind it,
    /// then the torn tail.
    unread: Vec<Range<usize>>,
}

/// One pass of [`replay_frames`], which applies nothing.
fn decide<'a, W: WalEntries>(
    data: &'a [u8],
    start: usize,
    context: &str,
) -> std::result::Result<Decided<W::Entry<'a>>, NotAnEntry> {
    let mut decided = Decided {
        entries: Vec::new(),
        unread: Vec::new(),
    };
    let mut search = Search::<W>::of(data);
    let mut pos = start;
    while pos < data.len() {
        pos = match read_at(data, pos, &mut search, context) {
            Read::Entry { entry, end } => {
                decided.entries.push(entry);
                end
            }
            Read::Torn { resumes } => {
                tracing::warn!(
                    "{context} holds a torn entry of an earlier version at offset {pos}: the \
                     entry behind it, at offset {resumes}, is read"
                );
                decided.unread.push(pos..resumes);
                resumes
            }
            Read::Tail => {
                tracing::warn!("{context} cannot be read from offset {pos} on: a torn tail");
                decided.unread.push(pos..data.len());
                data.len()
            }
            Read::Corrupt(why) => return Err(NotAnEntry { offset: pos, why }),
        };
    }
    Ok(decided)
}

/// Whether `len` is the length of an entry that holds an id behind its
/// opcode, and nothing else.
pub(crate) fn id_entry_len(len: usize) -> bool {
    len == 1 + 8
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
        if replayed.read_up_to_a_tail(data) {
            truncate_torn_tail(wal_path, read.len(), data, context)?;
            self.emptied(wal_path);
            return Ok(());
        }
        let kept = keep_unreadable(wal_path, unreadable, context)?;
        if let Err(error) = crate::storage::atomic_write::atomic_write(wal_path, read) {
            self.directory_not_synced(wal_path);
            return Err(Error::Index(format!(
                "{context} holds {} bytes its replay cannot read, kept in {}, and could not be \
                 rewritten without them ({error})",
                unreadable.len(),
                kept.display()
            )));
        }
        self.replaced(wal_path);
        tracing::warn!(
            kept = %kept.display(),
            cut_bytes = unreadable.len(),
            kept_bytes = read.len(),
            "{context} rewritten without the bytes its replay could not read; they are kept"
        );
        Ok(())
    }
}

/// `data` in two: what is outside `unread`, ranges in order, and what is
/// in them.
fn split(data: &[u8], unread: &[Range<usize>]) -> (Vec<u8>, Vec<u8>) {
    let (mut read, mut set_aside) = (Vec::with_capacity(data.len()), Vec::new());
    let mut from = 0;
    for gone in unread {
        read.extend_from_slice(&data[from..gone.start]);
        set_aside.extend_from_slice(&data[gone.clone()]);
        from = gone.end;
    }
    read.extend_from_slice(&data[from..]);
    (read, set_aside)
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
