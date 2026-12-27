//! The replay rule of the length-framed WALs (`replay_frames`) for a last
//! frame whose length reached the disk before all its bytes did, and for a
//! frame that is no entry: corruption where it carries a CRC, a torn entry
//! of 8.2.0 where it does not (`wal_legacy_tear_tests`: at every length,
//! for the three WALs; `wal_reading_tests`: the rule).

use super::replay::NotAnEntry;
use super::{frame, replay_frames, Layout, Replayed, WalEntries};

/// The one entry these tests accept: opcode 0x02 and an id, kept in replay
/// order.
#[derive(Default)]
struct Removes(Vec<u64>);

impl WalEntries for Removes {
    type Entry = u64;

    const LAYOUT: Layout = Layout::Rows;

    fn decode(body: &[u8]) -> Result<u64, String> {
        match body.split_first() {
            Some((0x02, id)) => super::id_entry(id),
            _ => Err("not a remove".to_owned()),
        }
    }

    fn apply(&mut self, id: u64) {
        self.0.push(id);
    }
}

/// What a replay of `data` reads, and the ids of its entries.
pub(super) fn replay(data: &[u8]) -> (Result<Replayed<'_>, NotAnEntry>, Vec<u64>) {
    let mut removes = Removes::default();
    let replayed = replay_frames(data, 0, "Test WAL", &mut removes);
    (replayed, removes.0)
}

/// A whole, valid entry of 8.2.0: 13 bytes.
const VALID: [u8; 13] = [9, 0, 0, 0, 0x02, 1, 2, 3, 4, 5, 6, 7, 8];

/// `VALID`, then `tail`.
fn after_valid(tail: &[u8]) -> Vec<u8> {
    let mut data = VALID.to_vec();
    data.extend_from_slice(tail);
    data
}

/// Asserts the replay of `data` read `VALID` and nothing behind it, and that
/// the next one reads the same of what it leaves.
fn assert_torn_after_valid(data: &[u8]) {
    let (replayed, ids) = replay(data);
    let replayed = replayed.expect("a torn tail is no corruption");
    assert_eq!(replayed.aside, data[VALID.len()..], "all behind the entry");
    assert_eq!((replayed.entries, ids.len()), (1, 1));
    let (again, same) = replay(&replayed.kept);
    assert_eq!(same, ids);
    assert_eq!(again.map(|again| again.aside), Ok(vec![]));
}

/// A frame with a CRC whose body, no entry, ends in the bytes `end`.
fn no_entry(end: [u8; 2]) -> Vec<u8> {
    frame(&[0x01, 1, 1, 1, 1, 1, 1, end[0], end[1]]).expect("test: a frame")
}

#[test]
fn a_last_entry_whose_body_is_zeros_from_its_first_byte_is_a_torn_tail() {
    assert_torn_after_valid(&after_valid(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
}

/// PROBE_B's shape: the length and the first bytes of the body reached the
/// disk, the rest did not.
#[test]
fn a_last_entry_whose_body_is_zeros_from_its_middle_is_a_torn_tail() {
    assert_torn_after_valid(&after_valid(&[
        9, 0, 0, 0, 0x01, 0xAA, 0xBB, 0, 0, 0, 0, 0, 0,
    ]));
}

#[test]
fn a_last_entry_whose_last_byte_alone_is_zero_is_a_torn_tail() {
    assert_torn_after_valid(&after_valid(&[9, 0, 0, 0, 0x01, 1, 1, 1, 1, 1, 1, 1, 0]));
}

/// Zeros from inside the length prefix: two empty frames, the first of
/// them not the last of the file.
#[test]
fn zero_bytes_from_a_length_prefix_to_the_end_are_a_torn_tail() {
    assert_torn_after_valid(&after_valid(&[0; 8]));
    assert_torn_after_valid(&after_valid(&[0; 4]));
    assert_torn_after_valid(&after_valid(&[0; 3]));
}

/// A frame without a CRC says nothing that tells corruption from the tear
/// 8.2.0 left: nothing behind it, it is the end.
#[test]
fn a_last_frame_without_a_crc_that_is_no_entry_is_a_torn_tail() {
    assert_torn_after_valid(&after_valid(&[9, 0, 0, 0, 0x01, 0, 0, 0, 0, 0, 0, 0, 1]));
}

#[test]
fn a_frame_without_a_crc_that_is_no_entry_is_skipped_to_the_entry_behind_it() {
    let no_entry = [9, 0, 0, 0, 0x01, 1, 1, 1, 1, 1, 1, 1, 1];
    let data = [&VALID[..], &no_entry, &VALID].concat();

    let (replayed, ids) = replay(&data);

    let whole = frame(&VALID[4..]).expect("test: a frame");
    let expected = Replayed {
        entries: 2,
        kept: [&whole[..], &whole].concat().into(),
        aside: no_entry.to_vec(),
    };
    assert_eq!(replayed, Ok(expected), "written back with CRCs");
    assert_eq!(ids.len(), 2);
}

#[test]
fn a_last_frame_with_its_crc_that_is_no_entry_is_corruption() {
    let data = after_valid(&no_entry([1, 1]));
    let (replayed, _) = replay(&data);
    let refused = replayed.expect_err("whole, and no crash left it");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
    assert!(refused.why.contains("not a remove"), "{}", refused.why);
}

/// An entry that is no entry, its body ending in zeros, with a valid entry
/// behind it: the zeros are not the end of the file.
#[test]
fn a_frame_with_its_crc_that_is_no_entry_with_an_entry_behind_it_is_corruption() {
    let mut data = after_valid(&no_entry([0, 0]));
    data.extend_from_slice(&VALID);
    let (replayed, ids) = replay(&data);
    let refused = replayed.expect_err("an acknowledged entry may follow it");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
    assert_eq!(ids.len(), 0, "nothing is applied");
}

/// Zero bytes after a whole entry that is no entry and does not end in
/// zeros: the zeros are a torn tail of their own, the entry before them
/// still corruption.
#[test]
fn zeros_behind_a_whole_frame_that_is_no_entry_do_not_make_it_a_tail() {
    let mut data = after_valid(&no_entry([1, 1]));
    data.extend_from_slice(&[0; 4]);
    let (replayed, _) = replay(&data);
    let refused = replayed.expect_err("whole and non-zero");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
}

#[test]
fn a_valid_last_entry_ending_in_zeros_is_read() {
    let data = after_valid(&[9, 0, 0, 0, 0x02, 1, 0, 0, 0, 0, 0, 0, 0]);
    let (replayed, ids) = replay(&data);
    assert_eq!(replayed.expect("valid").kept, data);
    assert_eq!(ids.len(), 2);
}
