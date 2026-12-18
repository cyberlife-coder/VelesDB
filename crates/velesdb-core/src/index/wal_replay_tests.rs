//! The torn tail of a length-framed WAL (`replay_frames`): a crash during
//! an append leaves the last entry short, or whole by its length with its
//! bytes zeros from some offset to the end of the file — its length reached
//! the disk before all its bytes did. The replay stops before either. A
//! whole entry that is no entry and does not end the file in zero bytes is
//! corruption, wherever it is.

use super::{replay_frames, NotAnEntry, Replayed};

/// The one entry these tests accept: opcode 0x02 and 8 bytes.
fn apply(body: &[u8]) -> Result<(), String> {
    if body.len() == 9 && body[0] == 0x02 {
        Ok(())
    } else {
        Err("no entry".to_owned())
    }
}

fn replay(data: &[u8]) -> Result<Replayed, NotAnEntry> {
    replay_frames(data, 0, "Test WAL", apply)
}

/// A whole, valid entry: 13 bytes.
const VALID: [u8; 13] = [9, 0, 0, 0, 0x02, 1, 2, 3, 4, 5, 6, 7, 8];

/// `VALID`, then `tail`.
fn after_valid(tail: &[u8]) -> Vec<u8> {
    let mut data = VALID.to_vec();
    data.extend_from_slice(tail);
    data
}

/// Asserts the replay of `data` read `VALID` and stopped behind it.
fn assert_torn_after_valid(data: &[u8]) {
    let replayed = replay(data).expect("a torn tail is no corruption");
    assert_eq!(
        replayed,
        Replayed {
            entries: 1,
            good_len: VALID.len()
        },
        "stops behind the entry it read whole"
    );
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

#[test]
fn a_last_entry_that_is_no_entry_and_ends_in_a_non_zero_byte_is_corruption() {
    let data = after_valid(&[9, 0, 0, 0, 0x01, 0, 0, 0, 0, 0, 0, 0, 1]);
    let refused = replay(&data).expect_err("whole, and no crash left it");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
}

/// An entry that is no entry, its bytes ending in zeros, with a valid
/// entry behind it: the zeros are not the end of the file.
#[test]
fn an_entry_ending_in_zeros_with_an_entry_behind_it_is_corruption() {
    let mut data = after_valid(&[9, 0, 0, 0, 0x01, 1, 0, 0, 0, 0, 0, 0, 0]);
    data.extend_from_slice(&VALID);
    let refused = replay(&data).expect_err("an acknowledged entry may follow it");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
}

/// Zero bytes after a whole entry that is no entry and does not end in
/// zeros: the zeros are a torn tail of their own, the entry before them
/// still corruption.
#[test]
fn zeros_behind_a_whole_entry_that_is_no_entry_do_not_make_it_a_tail() {
    let data = after_valid(&[9, 0, 0, 0, 0x01, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0]);
    let refused = replay(&data).expect_err("whole and non-zero");
    assert_eq!(refused.offset, VALID.len(), "names the entry");
}

#[test]
fn a_valid_last_entry_ending_in_zeros_is_read() {
    let data = after_valid(&[9, 0, 0, 0, 0x02, 1, 0, 0, 0, 0, 0, 0, 0]);
    let replayed = replay(&data).expect("valid");
    assert_eq!(replayed.entries, 2);
    assert_eq!(replayed.good_len, data.len());
}
