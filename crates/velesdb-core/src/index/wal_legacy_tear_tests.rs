//! Logs 8.2.0 wrote, torn in the middle.
//!
//! 8.2.0 never cut a torn tail: the entries of its next session, or of the
//! writes after the one it refused, are appended behind the bytes that
//! reached the file. A torn frame with rows behind it is a normal state of
//! its files, and no open may fail for it or show less than 8.2.0 did.
//!
//! The bytes are those the published 8.2.0 wrote for the statements named
//! beside them; each frame is then torn at every length.
//! `collection/core/legacy_tear_tests.rs` opens whole collections on them.

use std::path::Path;

use super::CRC_FRAME;
use crate::collection::graph::{edge_wal, ConcurrentEdgeStore, GraphEdge};
use crate::index::bm25::Bm25Index;
use crate::index::bm25_persistence_wal::{self, Replay};
use crate::index::sparse::persistence::wal_replay as sparse_replay;
use crate::index::sparse::SparseInvertedIndex;
use crate::index::wal_appender::WalAppender;

/// Edges 1 to 4 added (`KNOWS`, edge 2 with a property), edge 1 removed.
const EDGES: &str = "3f000000017b226964223a312c22736f75726365223a312c22746172676574223a322c226c6162656c223a224b4e4f5753222c2270726f70657274696573223a7b7d7d44000000017b226964223a322c22736f75726365223a322c22746172676574223a332c226c6162656c223a224b4e4f5753222c2270726f70657274696573223a7b2277223a327d7d3f000000017b226964223a332c22736f75726365223a332c22746172676574223a342c226c6162656c223a224b4e4f5753222c2270726f70657274696573223a7b7d7d3f000000017b226964223a342c22736f75726365223a342c22746172676574223a352c226c6162656c223a224b4e4f5753222c2270726f70657274696573223a7b7d7d09000000020100000000000000";
/// Rows 1 to 6 upserted, row n with the pairs (5, n) and (6, 1); row 1
/// deleted. Without the header of the generation.
const SPARSE: &str = "1d00000001010000000000000002000000050000000000803f060000000000803f1d000000010200000000000000020000000500000000000040060000000000803f1d000000010300000000000000020000000500000000004040060000000000803f1d000000010400000000000000020000000500000000008040060000000000803f1d00000001050000000000000002000000050000000000a040060000000000803f1d00000001060000000000000002000000050000000000c040060000000000803f09000000020100000000000000";
/// Rows 1 to 6 upserted, row n with the text `w<n>w`; row 1 deleted.
const BM25: &str = "10000000010100000000000000030000007731771000000001020000000000000003000000773277100000000103000000000000000300000077337710000000010400000000000000030000007734771000000001050000000000000003000000773577100000000106000000000000000300000077367709000000020100000000000000";

fn bytes_of(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).expect("test: hex");
            u8::from_str_radix(pair, 16).expect("test: hex")
        })
        .collect()
}

/// The frames of a whole log of 8.2.0.
fn frames(hex: &str) -> Vec<Vec<u8>> {
    let mut rest = bytes_of(hex);
    let mut frames = Vec::new();
    while !rest.is_empty() {
        let len = u32::from_le_bytes(rest[..4].try_into().expect("test: a prefix")) as usize;
        let behind = rest.split_off(4 + len);
        frames.push(std::mem::replace(&mut rest, behind));
    }
    frames
}

/// What a log's open shows, in words two opens are compared by.
type Open = fn(&Path) -> Result<Vec<String>, String>;

fn open_edges(wal: &Path) -> Result<Vec<String>, String> {
    let store = ConcurrentEdgeStore::new();
    let _ = edge_wal::wal_replay(&mut WalAppender::new().lock(), wal, &store)
        .map_err(|e| e.to_string())?;
    let mut shown: Vec<_> = store.all_edges().iter().map(|e| format!("{e:?}")).collect();
    shown.sort();
    Ok(shown)
}

fn open_sparse(wal: &Path) -> Result<Vec<String>, String> {
    let index = SparseInvertedIndex::new();
    sparse_replay(wal, &index).map_err(|e| e.to_string())?;
    let postings = |term| {
        let mut held: Vec<_> = index
            .get_all_postings(term)
            .iter()
            .map(|p| format!("{term}: {}={}", p.doc_id, p.weight))
            .collect();
        held.sort();
        held
    };
    Ok([postings(5), postings(6)].concat())
}

/// The logs whose open shows every entry behind a tear.
const LOGS: [(&str, &str, Open); 2] = [
    ("edges.wal", EDGES, open_edges),
    ("sparse.wal", SPARSE, open_sparse),
];

/// The files an open kept beside the log, with what they hold.
fn kept_beside(wal: &Path) -> Vec<Vec<u8>> {
    std::fs::read_dir(wal.parent().expect("test: a directory"))
        .expect("test: the directory")
        .map(|entry| entry.expect("test: an entry").path())
        .filter(|path| path.to_string_lossy().contains(".unreadable-"))
        .map(|path| std::fs::read(path).expect("test: what is kept"))
        .collect()
}

/// Opens `data` as the log `name` twice: what the first open shows, the
/// second showing the same and keeping nothing more.
fn opened(name: &str, data: &[u8], open: Open) -> (Vec<String>, Vec<Vec<u8>>) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join(name);
    std::fs::write(&wal, data).expect("test: the log");
    let shown = open(&wal).unwrap_or_else(|e| panic!("{name}: the open fails: {e}"));
    let kept = kept_beside(&wal);
    assert_eq!(open(&wal).as_ref(), Ok(&shown), "{name}: opened again");
    assert_eq!(kept_beside(&wal).len(), kept.len(), "{name}: kept once");
    (shown, kept)
}

/// Whether a sparse upsert cut to `len` bytes holds whole pairs only: the
/// bytes of a row whose `indices` were longer than its `values`, which
/// 8.2.0 acknowledged. It is read with the pairs it holds.
fn is_an_unpaired_row(name: &str, frame: &[u8], len: usize) -> bool {
    name == "sparse.wal" && frame[4] == 0x01 && len >= 17 && (len - 17).is_multiple_of(8)
}

/// `frame`, a sparse upsert, cut to `len` bytes and declaring what it holds.
fn unpaired(frame: &[u8], len: usize) -> Vec<u8> {
    let mut held = frame[..len].to_vec();
    let pairs = u32::try_from((len - 17) / 8).expect("test: small");
    held[..4].copy_from_slice(&(13 + pairs * 8).to_le_bytes());
    held[13..17].copy_from_slice(&pairs.to_le_bytes());
    held
}

#[test]
fn a_frame_torn_at_any_length_hides_no_entry_behind_it() {
    for (name, hex, open) in LOGS {
        let frames = frames(hex);
        for torn in 0..frames.len() - 1 {
            for len in 1..frames[torn].len() {
                let fragment = &frames[torn][..len];
                let (before, behind) = (frames[..torn].concat(), frames[torn + 1..].concat());
                let file = [&before, fragment, &behind].concat();
                let is_a_row = is_an_unpaired_row(name, &frames[torn], len);
                let row = is_a_row.then(|| unpaired(&frames[torn], len));
                let whole = [before, row.unwrap_or_default(), behind].concat();

                let (shown, kept) = opened(name, &file, open);

                let (expected, _) = opened(name, &whole, open);
                assert_eq!(shown, expected, "{name}: frame {torn} cut to {len} bytes");
                let fragments = if is_a_row {
                    vec![]
                } else {
                    vec![fragment.to_vec()]
                };
                assert_eq!(kept, fragments, "{name}: frame {torn} cut to {len} bytes");
            }
        }
    }
}

/// A text can hold the bytes of an entry, so a torn BM25 WAL shows nothing:
/// it is set aside whole, and the index rebuilt from the payloads
/// (`bm25_coverage_tests`). At some lengths the torn entry decodes, its
/// text made of the entries behind it; none is read.
#[test]
fn a_bm25_wal_with_a_torn_entry_in_it_is_not_trusted() {
    let frames = frames(BM25);
    for torn in 0..frames.len() - 1 {
        for len in 1..frames[torn].len() {
            let mut pieces = frames.clone();
            pieces[torn].truncate(len);
            let dir = tempfile::tempdir().expect("test: tempdir");
            let wal = dir.path().join("bm25.wal");
            std::fs::write(&wal, pieces.concat()).expect("test: the log");
            let open = || {
                let replay = bm25_persistence_wal::wal_replay(
                    &mut WalAppender::new().lock(),
                    &wal,
                    &Bm25Index::new(),
                );
                replay.expect("the open goes on")
            };

            assert_eq!(open(), Replay::Untrusted, "frame {torn} cut to {len} bytes");

            assert_eq!(kept_beside(&wal), [pieces.concat()], "whole");
            assert_eq!(open(), Replay::Applied(0), "once");
        }
    }
}

/// Two sessions of 8.2.0 that each ended in a tear.
#[test]
fn two_tears_in_one_log_hide_no_entry() {
    for (name, hex, open) in LOGS {
        let frames = frames(hex);
        let mut pieces = frames.clone();
        pieces[0].truncate(9);
        pieces[2].truncate(11);

        let (shown, kept) = opened(name, &pieces.concat(), open);

        let whole = [frames[1].clone(), frames[3..].concat()].concat();
        assert_eq!(shown, opened(name, &whole, open).0, "{name}");
        assert_eq!(kept, [[&pieces[0][..], &pieces[2][..]].concat()], "{name}");
    }
}

/// A fragment of three bytes, before a frame whose length has its low
/// byte's high bit set: read as one prefix, the two carry the bit of a
/// frame with a CRC.
#[test]
fn three_bytes_of_a_prefix_are_no_frame_with_a_crc() {
    let edge = |id: u64| {
        let label = "L".repeat(130);
        let edge = GraphEdge::new(id, 1, 2, &label).expect("test: an edge");
        let mut body = vec![0x01];
        body.extend(serde_json::to_vec(&edge).expect("test: json"));
        let len = u32::try_from(body.len()).expect("test: small");
        assert_ne!(len & 0x80, 0, "the premise");
        [len.to_le_bytes().to_vec(), body].concat()
    };
    let (first, torn, last) = (edge(1), edge(2), edge(3));
    let file = [&first, &torn[..3], &last].concat();
    let prefix = [torn[0], torn[1], torn[2], last[0]];
    assert_ne!(u32::from_le_bytes(prefix) & CRC_FRAME, 0, "the premise");

    let (shown, kept) = opened("edges.wal", &file, open_edges);

    let whole = [first, last].concat();
    assert_eq!(shown, opened("edges.wal", &whole, open_edges).0);
    assert_eq!(kept, [torn[..3].to_vec()]);
}

/// The add of an edge 8.2.0 lost sight of behind a tear, and the add of
/// the same id it then took: the later one is the edge.
#[test]
fn the_later_of_two_adds_of_one_edge_is_the_edge() {
    let frames = frames(EDGES);
    let other = String::from_utf8(frames[3][5..].to_vec()).expect("test: json");
    let body = other.replace("KNOWS", "LIKES").into_bytes();
    let again = [frames[3][..5].to_vec(), body].concat();
    let file = [&frames[1][..], &frames[2][..20], &frames[3], &again].concat();

    let (shown, _) = opened("edges.wal", &file, open_edges);

    let whole = [&frames[1][..], &again].concat();
    assert_eq!(shown, opened("edges.wal", &whole, open_edges).0);
}
