//! What this version acknowledged is read back, whatever 8.2.0 left before it
//! and whatever a disk altered in it: no open drops such an entry unless it
//! is the last, and altered. Where it cannot read one, it refuses the log.

use super::wal_two_tears_tests::{edge_of, ours, remove, row_of, try_edges, try_sparse, TryOpen};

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
        let Ok((read, _)) = open(&altered) else {
            continue;
        };
        for (n, one) in shows.iter().enumerate() {
            let is_shown = read.iter().any(|entry| entry.starts_with(one));
            assert!(is_shown || Some(n) == hit, "bit {bit}: {read:?}, not {one}");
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

/// A length altered so that its frame ends where the file does is that of no
/// torn tail while whole frames are behind it.
#[test]
fn a_length_that_reaches_the_end_of_the_file_hides_no_entry() {
    let edges: Vec<_> = (1..4).map(|id| ours(&edge_of(id, 80))).collect();
    let rows: Vec<_> = (1..4).map(|id| ours(&row_of(id, &[(5, 1.0)]))).collect();
    for (entries, open) in [(edges, try_edges as TryOpen), (rows, try_sparse)] {
        let mut log = entries.concat();
        let len = u32::try_from(log.len() - 8).expect("test: small");
        log[..4].copy_from_slice(&(len | 1 << 31).to_le_bytes());

        let refused = open(&log).expect_err("two whole frames are behind it");

        assert_eq!(refused.offset, 0);
    }
}

/// A frame that lost the bit of its CRC is read as one of 8.2.0, and its CRC
/// set aside; where the CRC begins as a frame with one, the log is refused.
#[test]
fn a_frame_that_lost_the_bit_of_its_crc_is_read_or_the_log_refused() {
    let (mut read, mut refused) = (0, 0);
    for id in 1..64 {
        let entries = [id, 100, 101].map(|id| ours(&edge_of(id, 80)));
        let begins_a_frame = entries[0].last().is_some_and(|last| last & 0x80 != 0);
        let mut log = entries.concat();
        log[3] &= 0x7f;
        match try_edges(&log) {
            Ok((shown, _)) => {
                assert_eq!(shown.len(), 3, "{id}: {shown:?}");
                assert!(!begins_a_frame, "{id}");
                read += 1;
            }
            Err(corrupt) => {
                assert!(begins_a_frame, "{id}: {corrupt:?}");
                refused += 1;
            }
        }
    }
    assert!(read > 9 && refused > 9, "{read} read, {refused} refused");
}

/// A damaged frame in front of one of this version is no tear of 8.2.0,
/// whatever its bytes hold: the open that let the other be appended would
/// have taken a tear out.
#[test]
fn a_damaged_frame_with_one_behind_it_is_refused_whatever_it_holds() {
    let mut damaged = ours(&remove(0x0200_0000_0900));
    *damaged.last_mut().expect("test: a CRC") ^= 1;
    let log = [damaged, ours(&edge_of(1, 80))].concat();

    let refused = try_edges(&log).expect_err("a frame of this version was altered");

    assert_eq!(refused.offset, 0);
}
