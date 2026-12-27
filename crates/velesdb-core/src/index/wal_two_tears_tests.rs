//! A log of 8.2.0 with one tear or two, at every length of the frames torn:
//! the first open, the second and the third show the same, and what they
//! show is what every whole entry of the log says.
//!
//! What this version then appends behind changes neither: the next open shows
//! that too, and leaves the log as it is.
//!
//! What the bytes cannot tell is left out, and named: a torn entry that the
//! bytes behind it complete is one that is whole ([`Log::completed`]). An
//! entry that adds something, whole behind the tear, is read even then.

use super::replay::NotAnEntry;
use super::{frame, replay_frames};
use crate::collection::graph::{edge_wal, ConcurrentEdgeStore, GraphEdge};
use crate::index::sparse::persistence_unpaired::SparseEntries;
use crate::index::sparse::SparseInvertedIndex;

const ADD: u8 = 1;

/// `body` as 8.2.0 framed it.
pub(super) fn legacy(body: &[&[u8]]) -> Vec<u8> {
    let body = body.concat();
    let len = u32::try_from(body.len()).expect("test: small");
    [&len.to_le_bytes()[..], &body].concat()
}

pub(super) fn remove(id: u64) -> Vec<u8> {
    legacy(&[&[2], &id.to_le_bytes()])
}

fn edge(id: u64) -> Vec<u8> {
    let edge = GraphEdge::new(id, 1, 2, "X").expect("test: an edge");
    legacy(&[&[ADD], &serde_json::to_vec(&edge).expect("test: json")])
}

/// The add of an edge whose body has `len` bytes.
pub(super) fn edge_of(id: u64, len: usize) -> Vec<u8> {
    let of = |label: &str| {
        let edge = GraphEdge::new(id, 1, 2, label).expect("test: an edge");
        legacy(&[&[ADD], &serde_json::to_vec(&edge).expect("test: json")])
    };
    let shortest = of("X").len() - 4;
    of(&"X".repeat(len - shortest + 1))
}

/// Two pairs: (5, `id`) and (6, -1).
fn row(id: u8) -> Vec<u8> {
    row_of(u64::from(id), &[(5, f32::from(id)), (6, -1.0)])
}

pub(super) fn row_of(id: u64, pairs: &[(u32, f32)]) -> Vec<u8> {
    let count = u32::try_from(pairs.len()).expect("test: small");
    let pairs = pairs
        .iter()
        .map(|(term, weight)| [term.to_le_bytes(), weight.to_le_bytes()].concat());
    let pairs = pairs.collect::<Vec<_>>().concat();
    legacy(&[&[ADD], &id.to_le_bytes(), &count.to_le_bytes(), &pairs])
}

/// `entry` as this version frames it.
pub(super) fn ours(entry: &[u8]) -> Vec<u8> {
    frame(&entry[4..]).expect("test: a frame")
}

/// What an open shows of a log, and the bytes it leaves in it.
type Open = fn(&[u8]) -> (Vec<String>, Vec<u8>);

/// [`Open`], or why it refuses the log.
pub(super) type TryOpen = fn(&[u8]) -> Result<(Vec<String>, Vec<u8>), NotAnEntry>;

pub(super) fn open_edges(data: &[u8]) -> (Vec<String>, Vec<u8>) {
    try_edges(data).expect("no log of 8.2.0 is corrupt")
}

pub(super) fn open_sparse(data: &[u8]) -> (Vec<String>, Vec<u8>) {
    try_sparse(data).expect("no log of 8.2.0 is corrupt")
}

pub(super) fn try_edges(data: &[u8]) -> Result<(Vec<String>, Vec<u8>), NotAnEntry> {
    let store = ConcurrentEdgeStore::new();
    let read = replay_frames(
        data,
        0,
        "Test WAL",
        &mut edge_wal::EdgeEntries { store: &store },
    )?;
    let mut shown: Vec<_> = store
        .all_edges()
        .iter()
        .map(|e| e.id().to_string())
        .collect();
    shown.sort();
    Ok((shown, read.kept.into_owned()))
}

pub(super) fn try_sparse(data: &[u8]) -> Result<(Vec<String>, Vec<u8>), NotAnEntry> {
    let index = SparseInvertedIndex::new();
    let mut entries = SparseEntries { index: &index };
    let read = replay_frames(data, 0, "Test WAL", &mut entries)?;
    let mut shown = Vec::new();
    for term in [5, 6] {
        let postings = index.get_all_postings(term);
        shown.extend(
            postings
                .iter()
                .map(|p| format!("{term}: {}={}", p.doc_id, p.weight)),
        );
    }
    shown.sort();
    Ok((shown, read.kept.into_owned()))
}

/// A log: its frames, and where some of them are cut.
struct Log<'f> {
    frames: &'f [Vec<u8>],
    /// The frame, and the bytes left of it, in order.
    tears: Vec<(usize, usize)>,
    open: Open,
    /// What this version may append behind it, each with a CRC.
    behind: &'f [Vec<u8>],
}

impl Log<'_> {
    fn held(&self, frame: usize) -> &[u8] {
        let torn = self.tears.iter().find(|&&(torn, _)| torn == frame);
        &self.frames[frame][..torn.map_or(self.frames[frame].len(), |&(_, len)| len)]
    }

    fn is_whole(&self, frame: usize) -> bool {
        self.held(frame).len() == self.frames[frame].len()
    }

    fn bytes(&self) -> Vec<u8> {
        let held = (0..self.frames.len()).map(|frame| self.held(frame));
        held.collect::<Vec<_>>().concat()
    }

    /// The whole frames, and the rows of whole pairs right before one: the
    /// same bytes as a row 8.2.0 took with more indices than values.
    fn acknowledged(&self) -> Vec<u8> {
        let of = |frame| {
            let held = self.held(frame);
            let entry_behind = frame + 1 < self.frames.len() && self.is_whole(frame + 1);
            let pairs = held.len().checked_sub(17).filter(|pairs| pairs % 8 == 0);
            match pairs.filter(|_| held[4] == ADD && held[5] != b'{') {
                _ if self.is_whole(frame) => held.to_vec(),
                Some(pairs) if entry_behind => {
                    let count = u32::try_from(pairs / 8).expect("test: small");
                    legacy(&[&held[4..13], &count.to_le_bytes(), &held[17..]])
                }
                _ => Vec::new(),
            }
        };
        (0..self.frames.len()).flat_map(of).collect()
    }

    /// Whether the bytes behind a torn frame complete it: it reads as an
    /// entry, or, with those of another torn frame alone, as a row of whole
    /// pairs, or all of them as one row torn at the end of the log.
    fn completed(&self) -> bool {
        self.tears.iter().any(|&(torn, held)| {
            let missing = self.frames[torn].len() - held;
            held > 4
                && (self.reach(torn, missing)
                    || self.ends_a_pair(torn, held)
                    || self.is_one_tear(torn, held))
        })
    }

    fn is_a_row(&self, frame: usize) -> bool {
        self.frames[frame][4] == ADD && self.frames[frame][5] != b'{'
    }

    /// Whether what is behind a row torn between two pairs, a torn frame the
    /// last, may be its other pairs: a removal there reads as one.
    fn is_one_tear(&self, torn: usize, held: usize) -> bool {
        let behind = (torn + 1..self.frames.len()).map(|frame| self.held(frame).len());
        self.is_a_row(torn)
            && held >= 17
            && (held - 17).is_multiple_of(8)
            && !self.is_whole(self.frames.len() - 1)
            && held + behind.sum::<usize>() < self.frames[torn].len()
    }

    /// Whether `missing` bytes are behind the frame `torn`, with no whole
    /// entry that adds something starting in them.
    fn reach(&self, torn: usize, mut missing: usize) -> bool {
        for frame in torn + 1..self.frames.len() {
            if missing == 0 || self.is_whole(frame) && self.held(frame)[4] == ADD {
                break;
            }
            missing = missing.saturating_sub(self.held(frame).len());
        }
        missing == 0
    }

    fn ends_a_pair(&self, torn: usize, held: usize) -> bool {
        let next = torn + 1;
        self.is_a_row(torn)
            && next < self.frames.len()
            && !self.is_whole(next)
            && held >= 17
            && (held + self.held(next).len() - 17).is_multiple_of(8)
    }

    /// Opens the log three times. Whether it was one of [`Self::completed`]
    /// that shows something else than what was acknowledged.
    fn check(&self) -> bool {
        let (shown, once) = (self.open)(&self.bytes());
        let (again, twice) = (self.open)(&once);
        assert_eq!(
            (&again, &twice),
            (&shown, &once),
            "{:?}: open 2",
            self.tears
        );
        assert_eq!(
            (self.open)(&twice),
            (again, twice),
            "{:?}: open 3",
            self.tears
        );
        self.check_behind(&shown, &once);
        let (acknowledged, _) = (self.open)(&self.acknowledged());
        if shown == acknowledged {
            return false;
        }
        assert!(
            self.completed(),
            "{:?}: {shown:?}, not {acknowledged:?}",
            self.tears
        );
        true
    }

    /// `left`, the log an open left, which showed `shown`, holds that and
    /// each of [`Self::behind`] once appended to it.
    fn check_behind(&self, shown: &[String], left: &[u8]) {
        for appended in self.behind {
            let (new, _) = (self.open)(appended);
            let mut both = [shown, &new].concat();
            both.sort();
            let log = [left, appended].concat();
            let (seen, kept) = (self.open)(&log);
            assert_eq!(seen, both, "{:?}, {appended:02x?} behind", self.tears);
            assert!(kept == log, "{:?}: written again", self.tears);
        }
    }
}

/// Every log of `frames` with one tear and with two, each of `behind`
/// appended.
fn check_all(frames: &[Vec<u8>], behind: &[Vec<u8>], open: Open) {
    let mut unlike = 0;
    let mut checked = 0;
    let cuts = |frame: usize| (1..frames[frame].len()).map(move |len| (frame, len));
    for first in 0..frames.len() {
        for one in cuts(first) {
            let others = (first + 1..frames.len()).flat_map(cuts).map(Some);
            for two in std::iter::once(None).chain(others) {
                let tears = std::iter::once(one).chain(two).collect();
                checked += 1;
                unlike += usize::from(
                    Log {
                        frames,
                        tears,
                        open,
                        behind,
                    }
                    .check(),
                );
            }
        }
    }
    assert!(unlike * 30 < checked, "{unlike} of {checked}");
}

#[test]
fn every_open_of_a_torn_edge_log_shows_what_was_acknowledged() {
    let frames = [edge(1), edge(2), remove(1), edge(3), remove(2), edge(4)];
    let edges = [ours(&edge(300)), ours(&edge(0x0200_0000_0009))].concat();
    check_all(&frames, &[edges], open_edges);
}

/// The first bytes of a torn removal and those of the edge behind it begin,
/// for some lengths of the edge, as a removal of this version does.
#[test]
fn a_torn_removal_and_an_edge_are_no_frame_of_this_version() {
    let edges = [ours(&edge(300))];
    let node = legacy(&[&[3], &1_u64.to_le_bytes()]);
    for (removal, len) in [
        (remove(1), 0x280),
        (remove(1), 0x380),
        (remove(1), 0x2_8000),
        (node.clone(), 0x280),
        (node, 0x380),
    ] {
        let frames = [edge(1), removal, edge_of(2, len), remove(7), edge(4)];
        for torn in 1..13 {
            for two in [
                None,
                Some((2, 1)),
                Some((2, 2)),
                Some((2, 9)),
                Some((2, 40)),
            ] {
                let tears = std::iter::once((1, torn)).chain(two).collect();
                let log = Log {
                    frames: &frames,
                    tears,
                    open: open_edges,
                    behind: &edges,
                };
                // What the bytes behind a tear complete, it names.
                log.check();
            }
        }
    }
}

/// The same with a third tear that ends the file: no whole entry is behind
/// them, and the log opens all the same.
#[test]
fn three_torn_entries_at_the_end_refuse_no_log() {
    let node = legacy(&[&[3], &1_u64.to_le_bytes()]);
    for (removal, len) in [
        (remove(1), 0x180),
        (remove(1), 0x280),
        (node.clone(), 0x280),
        (node, 0x380),
    ] {
        let torn = edge_of(2, len);
        for (first, second, third) in cuts_of_three() {
            let log = [
                &edge(1),
                &edge(3),
                &removal[..first],
                &torn[..second],
                &edge(4)[..third],
            ]
            .concat();

            let read = try_edges(&log);

            let (shown, _) =
                read.unwrap_or_else(|why| panic!("{first}, {second}, {third}: {why:?}"));
            assert!(shown.len() >= 2, "{first}, {second}, {third}: {shown:?}");
        }
    }
}

fn cuts_of_three() -> impl Iterator<Item = (usize, usize, usize)> {
    let of_two = |first| (1..24).flat_map(move |two| (1..24).map(move |three| (first, two, three)));
    (1..13).flat_map(of_two)
}

#[test]
fn every_open_of_a_torn_sparse_log_shows_what_was_acknowledged() {
    let frames = [row(1), row(2), remove(1), row(3), remove(2), row(4)];
    // The first bytes of a torn row, up to its opcode, and those of the row
    // appended behind it are the header of one row when the id of the latter
    // holds, at the right byte, the count of the former: two.
    let rows = |shift: u32| {
        let id = 2 << shift | if shift == 0 { 1 << 40 } else { 0 };
        [id, id + (1 << 62)]
            .map(|id| ours(&row_of(id, &[(5, 1.0)])))
            .concat()
    };
    let behind: Vec<_> = (0..56).step_by(8).map(rows).collect();
    check_all(&frames, &behind, open_sparse);
}

/// Whole entries that hold the bytes of a removal, then of the beginning of
/// another entry: they are read, and the log stays as it is or has a CRC in
/// each frame.
#[test]
fn a_whole_entry_is_not_cut_for_the_removal_its_bytes_hold() {
    let id_in_an_id = remove(0x0200_0000_0900);
    let mut held = vec![9, 0, 0, 0, 2, 0, 0, 0x80, 0, 0, 0, 0, 0];
    held.extend([9, 0, 0, 0, 2, 0, 0, 0x80, 0, 0, 0]);
    let count = 3_u32.to_le_bytes();
    let in_the_pairs = legacy(&[&[ADD], &7_u64.to_le_bytes(), &count, &held]);
    for (whole, behind, open) in [
        (&id_in_an_id, edge(3), open_edges as Open),
        (&id_in_an_id, row(3), open_sparse),
        (&in_the_pairs, row(3), open_sparse),
        (&in_the_pairs, remove(3), open_sparse),
    ] {
        for log in [vec![whole], vec![whole, &behind], vec![&behind, whole]] {
            let framed = log.iter().map(|entry| frame(&entry[4..]));
            let framed: Vec<_> = framed.map(|entry| entry.expect("test: a frame")).collect();
            let log = log.into_iter().cloned().collect::<Vec<_>>().concat();
            let (_, kept) = open(&log);
            assert!(kept == log || kept == framed.concat(), "{kept:02x?}");
        }
    }
}
