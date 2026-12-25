//! The reading of a log of 8.2.0 that is torn (`reading`): the one the
//! rule defines, by plain loops; what it reads of the logs where a full disk
//! or a crash left tears; and that natural rows, none torn, are read as they
//! are.

use std::ops::Range;

use serde_json::json;

use super::super::legacy::{Header, Layout, PAIR};
use super::{read, Pass, Piece, What};
use crate::collection::graph::GraphEdge;
use crate::index::wal_framing::{frame, replay_frames, WalEntries};

/// The entries of a WAL, kept as their bodies.
struct Bodies<const EDGES: bool>(Vec<Vec<u8>>);

impl<const EDGES: bool> WalEntries for Bodies<EDGES> {
    type Entry = Vec<u8>;

    const LAYOUT: Layout = if EDGES { Layout::Edges } else { Layout::Rows };

    fn decode(body: &[u8]) -> Result<Vec<u8>, String> {
        let whole = match body {
            [2, id @ ..] => id.len() == 8,
            [3, id @ ..] if EDGES => id.len() == 8,
            [1, json @ ..] if EDGES => serde_json::from_slice::<GraphEdge>(json).is_ok(),
            [1, row @ ..] if row.len() >= 12 => {
                let count = u32::from_le_bytes(row[8..12].try_into().expect("test: four bytes"));
                row.len() - 12 == count as usize * PAIR
            }
            _ => false,
        };
        whole
            .then(|| body.to_vec())
            .ok_or_else(|| "no entry".to_owned())
    }

    fn apply(&mut self, body: Vec<u8>) {
        self.0.push(body);
    }
}

/// What a replay of `data` reads, and the bytes it leaves and sets aside.
fn opened<const EDGES: bool>(data: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>, Vec<u8>) {
    let mut bodies = Bodies::<EDGES>(Vec::new());
    let read = replay_frames(data, 0, "Test WAL", &mut bodies);
    let read = read.expect("no log of 8.2.0 is corrupt");
    (bodies.0, read.kept.into_owned(), read.aside)
}

/// `body` as 8.2.0 framed it.
fn legacy(body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).expect("test: small");
    [&len.to_le_bytes(), body].concat()
}

fn removal(id: u64) -> Vec<u8> {
    legacy(&[&[2][..], &id.to_le_bytes()].concat())
}

fn row(id: u64, pairs: &[(u32, f32)]) -> Vec<u8> {
    let count = u32::try_from(pairs.len()).expect("test: small");
    let head = [&[1][..], &id.to_le_bytes(), &count.to_le_bytes()].concat();
    let pairs = pairs.iter();
    let pairs = pairs.flat_map(|(term, weight)| [term.to_le_bytes(), weight.to_le_bytes()]);
    legacy(&[head, pairs.collect::<Vec<_>>().concat()].concat())
}

fn edge(id: u64, words: usize) -> Vec<u8> {
    let text = ("t".to_owned(), json!("abcdefgh".repeat(words)));
    let edge = GraphEdge::new(id, id, 1, "X").expect("test: an edge");
    let json = serde_json::to_vec(&edge.with_properties([text].into()));
    legacy(&[&[1][..], &json.expect("test: json")].concat())
}

fn bytes_of(hex: &str) -> Vec<u8> {
    let digits = hex.as_bytes().chunks(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
    digits.map(|pair| byte(pair).expect("test: hex")).collect()
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        (mixed ^ (mixed >> 27)) % bound
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.index(all.len())]
    }

    fn index(&mut self, len: usize) -> usize {
        usize::try_from(self.below(len as u64)).expect("test: small")
    }

    fn weight(&mut self, rounded: bool) -> f32 {
        let weight = f32::from(u16::try_from(self.below(1 << 16)).expect("test: small")) / 65_521.0;
        if rounded {
            (weight * 100.0).round() / 100.0
        } else {
            weight * 1.700_001
        }
    }
}

/// What the module's rule says, by plain loops: at each offset, every piece
/// that may begin there with every end it may have.
struct Reference<'a> {
    data: &'a [u8],
    layout: Layout,
    /// The cost, the bytes aside and the first piece from each offset on.
    best: Vec<(u64, usize, What, usize)>,
}

impl Reference<'_> {
    /// What the headers cost that a piece from `at` on hides, by its length,
    /// when the pairs of it, if it has any, begin at `pairs`.
    fn hidden(&self, at: usize, pairs: usize) -> Vec<u64> {
        let mut cost = vec![0, 0];
        for inside in at + 1..self.data.len() {
            let counts = match self.layout.header_at(self.data, inside) {
                Some(Header::Removal) => inside % PAIR != pairs,
                header => header.is_some(),
            };
            cost.push(cost[inside - at] + if counts { 3 } else { 0 });
        }
        cost
    }

    /// The pieces that may begin at `at` and what each pays, in the order
    /// that equals keep.
    fn pieces<W: WalEntries>(&self, at: usize) -> Vec<(What, usize, u64)> {
        let (data, all) = (self.data, self.data.len());
        let len = data
            .get(at..at + 4)
            .map(|len| u32::from_le_bytes(len.try_into().expect("test: four bytes")) as usize);
        let header = self.layout.header_at(data, at);
        let whole = len
            .map(|len| at + 4 + len)
            .filter(|&end| header.is_some() && end <= all && W::decode(&data[at + 4..end]).is_ok());
        let mut pieces: Vec<_> = whole.map(|end| (What::Entry, end, 0)).into_iter().collect();
        if let (Some(Header::Add), Some(len), Layout::Rows) = (header, len, self.layout) {
            let held = (at + 17..at + 4 + len).step_by(PAIR);
            pieces.extend(
                held.filter(|&end| end < all)
                    .map(|end| (What::Short, end, 2)),
            );
        }
        let behind = |from: usize, is: fn(u8) -> bool| {
            let found = data.iter().skip(from).position(|&byte| is(byte));
            found.map_or(all, |found| from + found)
        };
        let control = behind(at + 5, |byte| byte < 0x20);
        let torn = at + self.layout.torn_at(data, at, control);
        let torn = torn.max(behind(at, |byte| byte != 0));
        pieces.extend((at + 1..=torn).map(|end| (What::Aside, end, 2)));
        let hidden = self.hidden(at, self.layout.pairs_of(data, at));
        for (_, end, cost) in &mut pieces {
            *cost += hidden[*end - at];
        }
        // Altered bytes: they are no row.
        let hidden = self.hidden(at, PAIR);
        pieces.extend((at + 1..=all).map(|end| (What::Aside, end, 8 + hidden[end - at])));
        pieces
    }

    fn read<W: WalEntries>(data: &[u8]) -> Vec<(What, Range<usize>)> {
        let mut all = Reference {
            data,
            layout: W::LAYOUT,
            best: vec![(0, 0, What::Aside, data.len()); data.len() + 1],
        };
        for at in (0..data.len()).rev() {
            let paid = all.pieces::<W>(at).into_iter().map(|(what, end, cost)| {
                let (behind, aside, ..) = all.best[end];
                let gone = if what == What::Aside { end - at } else { 0 };
                (behind + cost, aside + gone, what, end)
            });
            let least = paid.min_by_key(|&(cost, aside, ..)| (cost, aside));
            all.best[at] = least.expect("test: a piece begins anywhere");
        }
        let mut pieces = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let (.., what, end) = all.best[at];
            pieces.push((what, at..end));
            at = end;
        }
        pieces
    }
}

/// Six entries or fewer, most small, some with what other entries begin with;
/// one to three of them torn, or one byte of them another.
fn a_torn_log(rng: &mut Rng, edges: bool) -> Vec<u8> {
    let mut frames: Vec<_> = (0..2 + rng.below(5))
        .map(|_| match rng.below(5) {
            0 | 1 => {
                let small = 1 + rng.below(9);
                removal(rng.one_of(&[small, 0x0200_0000_0900, 1 << 40]))
            }
            _ if edges => edge(rng.below(99), 0),
            _ => {
                let pairs: Vec<_> = (0..rng.below(4))
                    .map(|_| {
                        let term = rng.one_of(&[9, 21, 5, 70_000]);
                        let weight = rng.one_of(&[2, 1, 0x3F80_0000, 0x3F80_0002]);
                        (term, f32::from_bits(weight))
                    })
                    .collect();
                row(rng.below(9), &pairs)
            }
        })
        .collect();
    for _ in 0..=rng.below(3) {
        let torn = rng.index(frames.len());
        let held = rng.index(frames[torn].len());
        frames[torn].truncate(held.max(1));
    }
    let mut log = frames.concat();
    if rng.below(4) == 0 {
        let at = rng.index(log.len());
        log[at] = u8::try_from(rng.below(256)).expect("test: a byte");
    }
    log
}

#[test]
fn the_reading_is_the_one_the_rule_defines() {
    fn check<const EDGES: bool>(rng: &mut Rng) {
        for _ in 0..700 {
            let log = a_torn_log(rng, EDGES);
            let pieces = read::<Bodies<EDGES>>(&log, 0..log.len());
            let pieces: Vec<_> = pieces.iter().map(|p| (p.what, p.range())).collect();
            assert_eq!(pieces, Reference::read::<Bodies<EDGES>>(&log), "{log:02x?}");
        }
    }
    check::<true>(&mut Rng(1));
    check::<false>(&mut Rng(2));
}

/// A run of whole entries long enough is certain: the replay searches around
/// the tears alone, and reads what a search of the whole log does.
#[test]
fn a_search_around_the_tears_reads_what_one_of_the_whole_log_does() {
    fn check<const EDGES: bool>(rng: &mut Rng) {
        for _ in 0..12 {
            let mut log = Vec::new();
            for _ in 0..3 {
                log.extend(a_torn_log(rng, EDGES));
                for id in 0..100 + rng.below(100) {
                    let pair = (9, f32::from_bits(0x3F80_0002));
                    log.extend(match id % 3 {
                        0 => removal(id),
                        _ if EDGES => edge(id, 0),
                        _ => row(id, &[pair, pair]),
                    });
                }
            }
            let (entries, kept, aside) = opened::<EDGES>(&log);
            let pieces = read::<Bodies<EDGES>>(&log, 0..log.len());
            let (gone, read): (Vec<&Piece>, _) = pieces.iter().partition(|p| p.what == What::Aside);
            let gone = gone.iter().map(|p| log[p.range()].to_vec());
            assert_eq!(aside, gone.collect::<Vec<_>>().concat());
            assert_eq!(entries.len(), read.len());
            assert_eq!(opened::<EDGES>(&kept), (entries, kept, vec![]), "again");
        }
    }
    check::<true>(&mut Rng(3));
    check::<false>(&mut Rng(4));
}

/// Adds that a full disk refused, each before a removal it took, then whole
/// ones: every whole entry is read, however many tears are before it.
#[test]
fn whole_entries_behind_any_number_of_refused_ones_are_read() {
    fn check<const EDGES: bool>(add: impl Fn(u64) -> Vec<u8>) {
        for (refused, percent) in [(1, 60), (3, 95), (8, 40), (40, 60), (40, 95)] {
            for behind in [1, 4, 100] {
                let mut log = Vec::new();
                let mut whole = Vec::new();
                for id in 0..refused {
                    let torn = add(100 + id);
                    log.extend(&torn[..torn.len() * percent / 100]);
                    whole.push(removal(id));
                    log.extend(removal(id));
                }
                whole.extend((0..behind).map(|id| add(200 + id)));
                log.extend((0..behind).flat_map(|id| add(200 + id)));

                let (read, ..) = opened::<EDGES>(&log);

                let whole: Vec<_> = whole.iter().map(|frame| frame[4..].to_vec()).collect();
                assert!(read == whole, "{refused} at {percent}%, {behind} behind");
            }
        }
    }
    for words in [0, 5, 100] {
        check::<true>(|id| edge(id, words));
    }
    let pairs = |n: u32| (0..n).map(|n| (n * 7 + 3, 0.5)).collect::<Vec<_>>();
    for words in [5, 100] {
        check::<false>(|id| row(id, &pairs(words)));
    }
}

/// Logs whose torn row, or removal, the entry behind it completes: it looks
/// whole, and hides the header of that entry.
#[test]
fn an_entry_that_hides_another_is_torn() {
    for (log, whole) in [
        (
            "150000000101000000000000000100000007000000cff7090000000284be28f1000000000900000002060015000000010200000000000000010000000200000079e9463f",
            &["150000000102", "0900000002"][..],
        ),
        (
            "2500000001030000000000000003000000e1e2ab8aba490c3e030000003dbd33bee432000000001500000001c0abb7f8fc150000000163980000000000000100000008000000e926b13e",
            &["150000000163"],
        ),
    ] {
        let log = bytes_of(log);
        let (read, ..) = opened::<false>(&log);
        for whole in whole {
            let whole = bytes_of(whole);
            let shown = read.iter().any(|body| body.starts_with(&whole[4..]));
            assert!(shown, "{whole:02x?} in {read:02x?}");
        }
    }
}

/// What this version appends to a log it has read, whole or torn at any of
/// its bytes, changes nothing of what the log shows.
#[test]
fn a_write_behind_a_torn_log_changes_no_later_open() {
    fn check<const EDGES: bool>(logs: Vec<Vec<u8>>) {
        for log in logs {
            let (read, kept, _) = opened::<EDGES>(&log);
            // Nine pairs, the first of term 2: what a removal begins with.
            let pairs: Vec<_> = (2..11).map(|term| (term, 0.5)).collect();
            let add = if EDGES { edge(77, 0) } else { row(79, &pairs) };
            for ours in [removal(78), add] {
                let framed = frame(&ours[4..]).expect("test: a frame");
                for cut in 0..framed.len() {
                    let again = opened::<EDGES>(&[&kept[..], &framed[..cut]].concat());
                    let torn = framed[..cut].to_vec();
                    assert_eq!(again, (read.clone(), kept.clone(), torn), "{log:02x?}");
                }
            }
        }
    }
    let mut rng = Rng(5);
    // A row torn between two pairs, a removal behind it.
    let mut rows = vec![
        bytes_of("150000000104000000000000000100000009000000020100000000000000"),
        bytes_of("1d00000001d968e9c2e201000002000000070000007a41edbe09000000020200000000000000"),
    ];
    rows.extend((0..60).map(|_| a_torn_log(&mut rng, false)));
    check::<false>(rows);
    check::<true>((0..60).map(|_| a_torn_log(&mut rng, true)).collect());
}

/// A frame of this version altered before the last is corruption, whatever
/// the ones behind it hold.
#[test]
fn an_altered_frame_with_a_crc_is_no_tear() {
    let pairs: Vec<_> = (2..11).map(|term| (term, 0.5)).collect();
    let whole = [removal(1), row(2, &pairs), row(3, &pairs)];
    let framed = |entry: &Vec<u8>| frame(&entry[4..]).expect("test: a frame");
    let log: Vec<u8> = whole.iter().flat_map(framed).collect();
    let second = framed(&whole[0]).len();
    for altered in second + 4..second + framed(&whole[1]).len() {
        let mut log = log.clone();
        log[altered] ^= 1;
        let mut bodies = Bodies::<false>(Vec::new());
        let read = replay_frames(&log, 0, "Test WAL", &mut bodies);
        assert_eq!(read.map_err(|corrupt| corrupt.offset), Err(second));
        assert!(bodies.0.is_empty(), "nothing is applied");
    }
}

/// Two tears, the second of which leaves bytes that begin no entry when the
/// first is taken for a whole row.
#[test]
fn what_is_left_behind_a_row_must_begin_an_entry() {
    let row = |id: u8| row(u64::from(id), &[(5, f32::from(id)), (6, -1.0)]);
    let whole = [row(1), row(2), removal(1), row(3), removal(2), row(4)];
    for (first, second) in [((1, 22), (3, 6)), ((3, 19), (5, 9))] {
        let mut torn = whole.clone();
        for (frame, held) in [first, second] {
            torn[frame].truncate(held);
        }
        let (read, ..) = opened::<false>(&torn.concat());
        let expected = (0..whole.len()).filter(|&n| n != first.0 && n != second.0);
        let expected: Vec<_> = expected.map(|n| whole[n][4..].to_vec()).collect();
        assert_eq!(read, expected, "{first:?}, {second:?}");
    }
}

/// Bytes altered at two places cost the entries there, and none between.
#[test]
fn entries_between_altered_ones_are_read() {
    fn check<const EDGES: bool>(add: impl Fn(u64) -> Vec<u8>) {
        let whole: Vec<_> = (0..40)
            .map(|id| if id % 2 == 0 { removal(id) } else { add(id) })
            .collect();
        let mut altered = whole.clone();
        for entry in [5, 30] {
            altered[entry][3] = 0x7F;
        }
        let (read, ..) = opened::<EDGES>(&altered.concat());
        let whole = whole
            .iter()
            .enumerate()
            .filter(|(n, _)| ![5, 30].contains(n));
        let whole: Vec<_> = whole.map(|(_, frame)| frame[4..].to_vec()).collect();
        assert_eq!(read, whole);
    }
    check::<true>(|id| edge(id, 1));
    check::<false>(|id| row(id, &[(5, 0.5), (70, 0.25)]));
}

/// The bytes of a whole, empty row are inside a row of 13 pairs whose first
/// term is 1, where the weights are small whole numbers.
#[test]
fn a_row_that_holds_the_bytes_of_another_is_read_whole() {
    let pairs: Vec<_> = (1..14).map(|term| (term, 2.0)).collect();
    let whole = [removal(8), row(7, &pairs), removal(9)];
    let (read, _, aside) = opened::<false>(&whole.concat());
    let whole: Vec<_> = whole.iter().map(|frame| frame[4..].to_vec()).collect();
    assert_eq!((read, aside), (whole, vec![]));
}

/// Rows of small vocabularies hold what a removal begins with: a term 9 and a
/// weight whose low byte is 2. None is read otherwise than it was written,
/// and the log stays as it is but where a row holds one beside its pairs.
#[test]
fn natural_rows_none_torn_are_read_as_they_are() {
    let term = |term| u32::try_from(term).expect("test: 31 bits");
    let mut rng = Rng(6);
    for (terms, rounded) in [
        (16, false),
        (16, true),
        (64, false),
        (1_000, false),
        (1 << 31, true),
    ] {
        for most in [5, 200] {
            let mut log = Vec::new();
            let mut written = Vec::new();
            for id in 0..600 {
                let entry = if rng.below(4) == 0 {
                    removal(rng.below(id + 1))
                } else {
                    let pair = |rng: &mut Rng| (term(rng.below(terms)), rng.weight(rounded));
                    let pairs = (0..=rng.below(most)).map(|_| pair(&mut rng));
                    let mut pairs = pairs.collect::<Vec<_>>();
                    pairs.sort_by_key(|&(term, _)| term);
                    row(id, &pairs)
                };
                log.extend(&entry);
                written.push(entry[4..].to_vec());
            }
            let (read, _, aside) = opened::<false>(&log);
            assert!(read == written, "{terms} terms, {most} pairs");
            assert!(aside.is_empty(), "{terms} terms, {most} pairs");
        }
    }
}

/// Readings that one may still end at share their pieces, and the others are
/// not kept: what a pass holds follows the entries, not the bytes.
#[test]
fn a_pass_keeps_the_pieces_of_few_readings() {
    let rows = |id| row(id, &[(7, 0.5), (300, 0.25), (9_000, 0.75)]);
    let torn = |id: u64| rows(id)[..if id.is_multiple_of(50) { 30 } else { 41 }].to_vec();
    let logs = [
        vec![0; 1 << 16],
        (0..2_000).flat_map(torn).collect(),
        (0..5_000).flat_map(removal).collect::<Vec<_>>(),
    ];
    for log in logs {
        let mut pass = Pass::over(&log, 0, Layout::Rows, |_| true);
        (0..log.len()).rev().for_each(|at| pass.step(at));
        let kept = pass.pieces.all.len();
        let read = read::<Bodies<false>>(&log, 0..log.len()).len();
        assert!(kept <= read + 64, "{kept} pieces for a reading of {read}");
    }
}
