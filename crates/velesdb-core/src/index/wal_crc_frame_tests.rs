//! A frame that carries a CRC (`frame`): a crash that zeroed or cut its
//! last bytes leaves a frame that fails its CRC, and the replay stops
//! before it — never reading what is left as another entry, as a frame
//! without a CRC can be (a remove of 261 whose high bytes are zeros reads
//! as a remove of 5). A whole frame that fails its CRC with an entry behind
//! it is corruption. Frames an earlier version wrote, without a CRC, are
//! read as they were, before and among frames with one.

use super::{flagged_len, frame, next_entry, replay_frames, NotAnEntry, Replayed, CRC_FRAME};

/// The ids every entry the tests accept carried, in replay order.
fn replay(data: &[u8]) -> (Result<Replayed, NotAnEntry>, Vec<u64>) {
    let mut ids = Vec::new();
    let replayed = replay_frames(data, 0, "Test WAL", |body| {
        let (&op, id) = body.split_first().ok_or("empty")?;
        let id = <[u8; 8]>::try_from(id).map_err(|_| "not 8 bytes".to_owned())?;
        (op == 0x02).then_some(()).ok_or("not a remove")?;
        ids.push(u64::from_le_bytes(id));
        Ok(())
    });
    (replayed, ids)
}

/// A remove of `id`, framed.
fn remove(id: u64) -> Vec<u8> {
    let mut body = vec![0x02];
    body.extend_from_slice(&id.to_le_bytes());
    frame(&body).expect("test: frames")
}

/// `frame` with zeros from `from` to its end, as a crash leaves it.
fn zeroed_from(mut frame: Vec<u8>, from: usize) -> Vec<u8> {
    frame[from..].fill(0);
    frame
}

/// A remove frame without a CRC, as an earlier version wrote it.
fn legacy_remove(id: u64) -> Vec<u8> {
    let mut frame = 9u32.to_le_bytes().to_vec();
    frame.push(0x02);
    frame.extend_from_slice(&id.to_le_bytes());
    frame
}

#[test]
fn a_frame_is_its_flagged_length_its_body_and_the_crc_of_both() {
    let framed = remove(7);

    assert_eq!(framed.len(), 4 + 9 + 4);
    assert_eq!(framed[..4], (9 | CRC_FRAME).to_le_bytes());
    assert_eq!(framed[4], 0x02);
    let crc = crate::storage::snapshot::crc32_hash(&framed[..13]);
    assert_eq!(framed[13..], crc.to_le_bytes());
    let read = next_entry(&framed, 0, "Test WAL").expect("whole");
    assert_eq!((read.body, read.end, read.intact), (4..13, 17, true));
}

/// The torn removes of the review: 261 and 4294967301 keep only their low
/// byte, 5, when their high bytes are lost; neither is read as a remove of
/// 5, wherever the zeros start in the body, its CRC or its last byte.
#[test]
fn a_torn_remove_is_never_read_as_a_remove_of_another_id() {
    for id in [261, 4_294_967_301] {
        for from in [6, 9, 13] {
            let data = [remove(1), zeroed_from(remove(id), from)].concat();

            let (replayed, ids) = replay(&data);

            let replayed = replayed.expect("a torn tail is no corruption");
            assert_eq!(
                ids,
                [1],
                "remove({id}) zeroed from {from}: only the remove before it"
            );
            assert_eq!(replayed.good_len, 17, "it stops behind it");
        }
    }
}

#[test]
fn a_frame_cut_short_anywhere_is_a_torn_tail() {
    let whole = remove(261);
    for cut in 1..whole.len() {
        let data = [remove(1).as_slice(), &whole[..cut]].concat();

        let (replayed, ids) = replay(&data);

        assert_eq!(ids, [1], "cut at {cut}");
        assert_eq!(replayed.expect("torn").good_len, 17, "cut at {cut}");
    }
}

/// The removes a frame without a CRC could not tell from a torn one: an id
/// whose high bytes are zeros. Whole, with their CRC, they are read.
#[test]
fn a_remove_of_an_id_ending_in_zero_bytes_is_read() {
    let data = [remove(256), remove(5), remove(1 << 32)].concat();

    let (replayed, ids) = replay(&data);

    assert_eq!(ids, [256, 5, 1 << 32]);
    assert_eq!(replayed.expect("whole").good_len, data.len());
}

/// The last frame, whole by its length, whose bytes do not match its CRC
/// and are not zeros: what a crash leaves when its sectors reached the disk
/// out of order. A torn tail, as the vector WAL reads one.
#[test]
fn a_last_frame_failing_its_crc_is_a_torn_tail() {
    let mut broken = remove(261);
    broken[6] ^= 0xFF;
    let data = [remove(1), broken].concat();

    let (replayed, ids) = replay(&data);

    assert_eq!(ids, [1]);
    assert_eq!(replayed.expect("torn").good_len, 17);
}

/// A frame failing its CRC with a whole frame behind it: no crash leaves
/// it, and the entry behind it may be acknowledged.
#[test]
fn a_frame_failing_its_crc_with_an_entry_behind_it_is_corruption() {
    let mut broken = remove(261);
    broken[6] ^= 0xFF;
    let data = [remove(1), broken, remove(2)].concat();

    let (replayed, ids) = replay(&data);

    let refused = replayed.expect_err("corruption");
    assert_eq!(refused.offset, 17, "names the frame");
    assert!(refused.why.contains("CRC"), "{}", refused.why);
    assert_eq!(ids, [1], "nothing past it is read");
}

/// A WAL an earlier version wrote is read as it was, and so are the frames
/// this version appends behind it.
#[test]
fn frames_without_a_crc_are_read_before_and_among_frames_with_one() {
    let data = [legacy_remove(3), remove(4), legacy_remove(256), remove(5)].concat();

    let (replayed, ids) = replay(&data);

    assert_eq!(ids, [3, 4, 256, 5]);
    assert_eq!(replayed.expect("whole").good_len, data.len());
}

/// An earlier version's torn tail is still read by its rule: a frame that
/// is no entry, with zeros to the end of the file. That rule has no CRC to
/// go by — a frame without one whose zeros leave an entry that decodes is
/// read as that entry, as it was before.
#[test]
fn a_torn_frame_without_a_crc_is_still_a_torn_tail() {
    let data = [remove(1), zeroed_from(legacy_remove(261), 4)].concat();

    let (replayed, ids) = replay(&data);

    assert_eq!(ids, [1]);
    assert_eq!(replayed.expect("torn").good_len, 17);
}

#[test]
fn a_body_no_length_prefix_holds_beside_the_bit_is_refused() {
    let most = usize::try_from(CRC_FRAME - 1).expect("test: 64-bit");

    assert_eq!(flagged_len(most), Ok(u32::MAX));
    assert!(flagged_len(most + 1).is_err(), "2^31 bytes");
    assert_eq!(frame(&[]).map(|framed| framed.len()), Ok(8));
}
