//! What this version acknowledged is read back, whatever 8.2.0 left before it
//! and whatever a disk altered in it: no open drops such an entry unless it
//! is the last, and altered. Where it cannot read one, it refuses the log.

use super::wal_two_tears_tests::{legacy, ours, remove, row_of, try_edges, try_sparse, TryOpen};
use crate::collection::graph::GraphEdge;

/// The add of an edge whose body has `len` bytes.
fn edge_of(id: u64, len: usize) -> Vec<u8> {
    let of = |label: &str| {
        let edge = GraphEdge::new(id, 1, 2, label).expect("test: an edge");
        legacy(&[&[1], &serde_json::to_vec(&edge).expect("test: json")])
    };
    let shortest = of("X").len() - 4;
    of(&"X".repeat(len - shortest + 1))
}

/// A whole log of 8.2.0 whose last entry ends in the first four bytes of a
/// removal, or in the first bytes of any other entry, once a frame of this
/// version is behind it.
#[test]
fn no_whole_entry_of_8_2_0_hides_what_is_appended_behind_it() {
    for shift in (0..64).step_by(8) {
        let last = remove(9 << shift | 1);
        let log = [edge_of(1, 80), last].concat();
        for len in 80..80 + 256 {
            let appended: Vec<_> = (2..5).map(|id| ours(&edge_of(id, len))).collect();
            let log = [&log[..], &appended.concat()].concat();

            let (shown, kept) = try_edges(&log).expect("test: opens");

            assert_eq!(shown, ["1", "2", "3", "4"], "9 << {shift}, {len} bytes");
            assert!(kept == log, "9 << {shift}, {len} bytes: written again");
        }
    }
}

/// `entries` in frames of this version, each bit of them altered in turn:
/// the open refuses the log or shows every other entry, `shows` each. The
/// last, altered, is a torn tail.
fn check_every_bit(entries: &[Vec<u8>], shows: &[&str], open: TryOpen) {
    let log = entries.concat();
    for bit in 0..8 * log.len() {
        let mut altered = log.clone();
        altered[bit / 8] ^= 1 << (bit % 8);
        let mut end = 0;
        let hit = entries.iter().position(|entry| {
            end += entry.len();
            bit / 8 < end
        });
        let Ok((shown, _)) = open(&altered) else {
            continue;
        };
        for (n, one) in shows.iter().enumerate() {
            let is_shown = shown.iter().any(|shown| shown.starts_with(one));
            assert!(
                is_shown || Some(n) == hit,
                "bit {bit}: {shown:?}, not {one}"
            );
        }
    }
}

#[test]
fn no_bit_altered_in_one_entry_drops_another() {
    let edges: Vec<_> = (1..7).map(|id| ours(&edge_of(id, 80))).collect();
    check_every_bit(&edges, &["1", "2", "3", "4", "5", "6"], try_edges);
    let row = |id: u16| ours(&row_of(u64::from(id), &[(5, f32::from(id))]));
    let rows: Vec<_> = (1..7).map(row).collect();
    let shows = ["5: 1=", "5: 2=", "5: 3=", "5: 4=", "5: 5=", "5: 6="];
    check_every_bit(&rows, &shows, try_sparse);
}
