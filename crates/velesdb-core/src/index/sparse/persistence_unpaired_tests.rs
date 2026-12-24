//! Entries 8.2.0 wrote with more pairs declared than held, as bytes: what a
//! replay reads of them and of the entries around them.

use super::*;
use crate::index::sparse::persistence_wal::{wal_append_upsert, wal_replay};
use crate::index::wal_framing::frame;
use crate::index::wal_framing::replay_frames;

/// An upsert as 8.2.0 wrote it: the pairs of `terms`, `declared` of them.
fn upsert(id: u64, declared: u32, terms: &[u32]) -> Vec<u8> {
    let mut entry = (13 + declared * 8).to_le_bytes().to_vec();
    entry.push(WAL_OP_UPSERT);
    entry.extend_from_slice(&id.to_le_bytes());
    entry.extend_from_slice(&declared.to_le_bytes());
    for term in terms {
        entry.extend_from_slice(&term.to_le_bytes());
        entry.extend_from_slice(&1.0_f32.to_le_bytes());
    }
    entry
}

fn whole(id: u64) -> Vec<u8> {
    upsert(id, 1, &[5])
}

fn delete(id: u64) -> Vec<u8> {
    let mut entry = 9_u32.to_le_bytes().to_vec();
    entry.push(WAL_OP_DELETE);
    entry.extend_from_slice(&id.to_le_bytes());
    entry
}

/// The delete of `id` as this version writes it, with its CRC.
fn framed_delete(id: u64) -> Vec<u8> {
    let mut body = vec![WAL_OP_DELETE];
    body.extend_from_slice(&id.to_le_bytes());
    frame(&body).expect("test: a frame")
}

/// The ids posted under term 5 by a replay of the file `entries` make, and
/// by one of the file with a row appended behind them.
fn replayed(entries: &[Vec<u8>]) -> (Vec<u64>, Vec<u64>) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let wal = dir.path().join("sparse.wal");
    std::fs::write(&wal, entries.concat()).expect("test: the file");
    let read = || {
        let index = SparseInvertedIndex::new();
        wal_replay(&wal, &index).expect("the file is read");
        let ids = index.get_all_postings(5);
        let mut ids: Vec<u64> = ids.iter().map(|posting| posting.doc_id).collect();
        ids.sort_unstable();
        ids
    };
    let opened = read();
    let later = SparseVector::new(vec![(5, 1.0)]);
    wal_append_upsert(&wal, 99, &later).expect("test: a later row");
    (opened, read())
}

fn assert_reads(entries: &[Vec<u8>], ids: &[u64]) {
    let (opened, later) = replayed(entries);
    assert_eq!(opened, ids, "at the open");
    assert_eq!(later, [ids, &[99]].concat(), "with a row appended since");
}

#[test]
fn the_entries_behind_an_unpaired_one_are_read() {
    let unpaired = || upsert(2, 3, &[5]);
    assert_reads(&[whole(1), unpaired(), whole(3)], &[1, 2, 3]);
    assert_reads(&[whole(1), unpaired(), delete(1)], &[2]);
    assert_reads(&[whole(1), unpaired(), delete(1), delete(2)], &[]);
    assert_reads(&[whole(1), unpaired(), delete(1), whole(4)], &[2, 4]);
    assert_reads(&[whole(1), unpaired(), framed_delete(1)], &[2]);
    let second = upsert(3, 40, &[5, 7]);
    assert_reads(&[unpaired(), second, whole(4), whole(5)], &[2, 3, 4, 5]);
    assert_reads(&[upsert(2, 3, &[]), whole(3)], &[3]);
}

/// The pairs that are missing are, to the byte, the length of the entries
/// behind it: the entry read as declared ends where another starts.
#[test]
fn an_unpaired_entry_that_ends_where_another_starts_is_read_with_its_own_pairs() {
    let swallowed = [whole(3), whole(4), whole(5), delete(1)];
    assert_eq!(swallowed.concat().len(), 11 * PAIR, "the premise");
    let mut entries = vec![whole(1), upsert(2, 12, &[5])];
    entries.extend(swallowed);
    assert_reads(&entries, &[2, 3, 4, 5]);
    entries.push(whole(6));
    assert_reads(&entries, &[2, 3, 4, 5, 6]);
}

/// Behind the last entry there is nothing to tell an unpaired one from one
/// a crash cut short: it goes as a torn tail does, and nothing before it.
#[test]
fn an_unpaired_last_entry_is_a_torn_tail() {
    assert_reads(&[whole(1), upsert(2, 3, &[5])], &[1]);
}

#[test]
fn a_torn_tail_behind_an_unpaired_entry_is_cut_alone() {
    let mut torn = whole(4);
    torn.truncate(torn.len() - 3);
    assert_reads(&[whole(1), upsert(2, 3, &[5]), whole(3), torn], &[1, 2, 3]);
}

/// An upsert that holds its four pairs, the second of them `term` under a
/// weight whose lowest byte is `opcode`: the five bytes an entry starts with.
fn like_an_entry(term: u32, opcode: u8) -> Vec<u8> {
    let mut entry = upsert(1, 4, &[5, term, 6, 7]);
    entry[4 + UPSERT_LENGTH + PAIR + 4] = opcode;
    entry
}

/// Five bytes make no entry: a delete counts by what is behind it, an
/// upsert by its count, and one with a CRC by the CRC.
#[test]
fn an_entry_that_holds_its_pairs_is_read_with_all_of_them() {
    let delete_length = 9;
    let alike = [
        like_an_entry(delete_length, WAL_OP_DELETE),
        like_an_entry(delete_length | CRC_FRAME, WAL_OP_DELETE),
        like_an_entry(21, WAL_OP_UPSERT),
    ];
    for entry in alike {
        for file in [
            vec![entry.clone(), whole(2)],
            vec![whole(2), entry.clone()],
            vec![entry, framed_delete(2), whole(3)],
        ] {
            let entries = file.len() as u64;
            let data = file.concat();
            let index = SparseInvertedIndex::new();
            let read = replay_frames(&data, 0, "test", &mut SparseEntries { index: &index })
                .expect("no corruption");
            assert_eq!((read.entries, read.aside.len()), (entries, 0), "{data:?}");
            assert_eq!(index.get_all_postings(7).len(), 1, "{data:?}");
        }
    }
}
