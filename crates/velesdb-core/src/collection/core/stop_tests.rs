//! What an open finds after the process stopped: the index holds what is
//! stored, whatever the vector log and the last save of the index held.

use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::storing_tests::{
    copy_files, differences, indexing, opened_after_a_stop, row, rows, sparse_row, write_refused,
    Indexing, EVERY_INDEXING, SPARSE_WAL,
};
use crate::collection::core::write_hooks::{pause_after_row_write, pause_between_row_stores};
use crate::collection::search::pending::merge_hooks;
use crate::collection::types::Collection;
use crate::index::hnsw::persistence::save_window;
use crate::index::wal_framing::fault;
use crate::storage::atomic_write::{AtomicWriteBoundary, FaultGuard};
use crate::storage::{index_recheck, MmapStorage};

/// Forty-nine rows, all indexed and saved, and a hole to compact.
fn saved(dir: &tempfile::TempDir, how: Indexing) -> Collection {
    let collection = indexing(dir, how);
    collection.upsert_bulk(&rows(1..51)).expect("test: rows");
    collection.delete(&[50]).expect("test: delete");
    collection.flush_full().expect("test: flush");
    collection
}

/// Runs `work` on another thread, to its end.
fn elsewhere(work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(work).join().expect("test: thread");
}

fn compact(collection: &Collection) {
    let reclaimed = collection.compact_vector_storage().expect("test: compact");
    assert!(reclaimed > 0, "nothing was compacted: no log was emptied");
}

/// What an open of the files as they are now finds wrong in the index, and
/// an open after that one.
fn wrong_after_a_stop(collection: &Collection) -> Vec<String> {
    let copy = tempfile::tempdir().expect("test: directory");
    let opened = opened_after_a_stop(collection, &copy);
    let mut wrong = differences(&opened);
    let again = tempfile::tempdir().expect("test: directory");
    wrong.extend(differences(&opened_after_a_stop(&opened, &again)));
    wrong
}

fn assert_right_after_a_stop(collection: &Collection, case: &str) {
    assert_eq!(differences(collection), Vec::<String>::new(), "{case}");
    let wrong = wrong_after_a_stop(collection);
    assert_eq!(wrong, Vec::<String>::new(), "{case}, after a stop");
}

/// Another write's merge indexes the row of a write not refused yet, and the
/// index is saved: the refusal takes the row off the log.
#[test]
fn a_save_beside_a_refused_write_leaves_its_row_on_the_vector_stored() {
    let dir = tempfile::tempdir().expect("test: directory");
    drop(saved(&dir, Indexing::AtOnce));
    // The open emptied the log: nothing names the row but its next write.
    let collection = Collection::open(dir.path().join("c")).expect("test: open");
    let other = collection.clone();
    write_refused(&collection, move || {
        elsewhere(move || {
            other.index_current(&[1]);
            other.save_hnsw().expect("test: save");
        });
    });

    assert_right_after_a_stop(&collection, "refused");
}

/// The same once a compaction emptied the log.
#[test]
fn a_compaction_beside_a_refused_write_leaves_its_row_on_the_vector_stored() {
    for how in EVERY_INDEXING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = saved(&dir, how);
        let (compacting, saving) = (collection.clone(), collection.clone());
        let named = pause_between_row_stores(move || elsewhere(move || compact(&compacting)));
        write_refused(&collection, move || {
            elsewhere(move || {
                saving.index_current(&[1]);
                saving.save_hnsw().expect("test: save");
            });
        });
        drop(named);

        assert_right_after_a_stop(&collection, &format!("{how:?}"));
    }
}

/// Two writes of a row; the index is saved once the older one indexed its
/// vector over the newer, and before it settled on the one stored.
#[test]
fn a_save_between_the_ends_of_two_writes_leaves_the_vector_stored_last() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = saved(&dir, Indexing::AtOnce);
    let (newer, saving) = (collection.clone(), collection.clone());
    let stored = pause_after_row_write(move || {
        elsewhere(move || {
            newer.upsert(vec![row(1, 0.5)]).expect("test: newer");
            compact(&newer);
        });
    });
    let settling = merge_hooks::set_after_read(move || {
        elsewhere(move || saving.save_hnsw().expect("test: save"));
    });
    collection.upsert_bulk(&[row(1, 2.0)]).expect("test: older");
    drop((stored, settling));

    assert_right_after_a_stop(&collection, "two writes");
}

#[test]
fn a_stop_in_a_compaction_leaves_a_rewritten_row_on_its_new_vector() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = saved(&dir, Indexing::AtOnce);
    collection.upsert(vec![row(1, 0.5)]).expect("test: write");
    // What a compaction does before it saves the index.
    let mut vectors = collection.storage.vector_storage.write();
    assert!(vectors.compact().expect("test: compact") > 0);
    drop(vectors);

    assert_right_after_a_stop(&collection, "compacting");
}

#[test]
fn a_stop_in_an_open_leaves_a_rewritten_row_on_its_new_vector() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = saved(&dir, Indexing::AtOnce);
    collection.upsert(vec![row(1, 0.5)]).expect("test: write");
    drop(collection);
    // What an open does before it reads the index.
    let path = dir.path().join("c");
    drop(MmapStorage::new(&path, 2).expect("test: replay"));

    let opened = Collection::open(path).expect("test: open");
    assert_right_after_a_stop(&opened, "opening");
}

/// The record of a rewritten row is damaged: the log does not tell which row
/// it was of.
#[test]
fn a_damaged_record_leaves_its_row_on_the_vector_stored() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = saved(&dir, Indexing::AtOnce);
    // Of the first writes the log keeps nothing: it would name the row.
    compact(&collection);
    for row in [row(1, 0.5), row(2, 0.25)] {
        collection.upsert(vec![row]).expect("test: write");
    }
    // In the vector of the first record.
    flip_byte(&dir.path().join("c").join("vectors.wal"), 14);

    let wrong = wrong_after_a_stop(&collection);
    assert_eq!(wrong, Vec::<String>::new());
}

fn flip_byte(path: &std::path::Path, at: u64) {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path);
    let mut file = file.expect("test: open");
    let mut byte = [0];
    file.seek(SeekFrom::Start(at)).expect("test: seek");
    file.read_exact(&mut byte).expect("test: read");
    file.seek(SeekFrom::Start(at)).expect("test: seek");
    file.write_all(&[byte[0] ^ 0x40]).expect("test: write");
}

/// A reorder renumbers the vectors in the index's own file. A file it cannot
/// write next, on a full disk, ends it there.
#[test]
fn a_reorder_that_cannot_be_saved_leaves_every_row_on_its_vector() {
    for written in 0..3 {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, Indexing::AtOnce);
        collection.upsert_bulk(&rows(1..1_201)).expect("test: rows");
        collection.flush_full().expect("test: flush");
        drop(collection);
        // Opened again, the graph reads that file in place.
        let path = dir.path().join("c");
        drop(Collection::open(path.clone()).expect("test: open"));
        let collection = Collection::open(path).expect("test: open");
        let refusal = FaultGuard::inject_after(AtomicWriteBoundary::TemporaryFileSync, written);
        collection
            .reorder_for_locality()
            .expect_err("test: a refused file");
        drop(refusal);

        assert_right_after_a_stop(&collection, &format!("{written} files written"));
    }
}

/// While the index's files are written, the next open is asked for the
/// comparison, and no other save of the collection has begun.
#[test]
fn a_save_and_a_reorder_write_the_index_alone_and_asked() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = indexing(&dir, Indexing::AtOnce);
    collection.upsert_bulk(&rows(1..1_201)).expect("test: rows");
    let recheck = Arc::clone(collection.storage.vector_storage.read().recheck());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let window = {
        let (recheck, seen) = (Arc::clone(&recheck), Arc::clone(&seen));
        save_window::install(&collection.storage.path, move || {
            let alone = recheck.is_saving();
            seen.lock().push((recheck.is_asked(), alone));
        })
    };
    collection.flush_full().expect("test: flush");
    collection.reorder_for_locality().expect("test: reorder");
    drop(window);

    assert_eq!(*seen.lock(), [(true, true), (true, true)]);
    assert!(!recheck.is_asked() && !recheck.is_saving());
}

/// A reorder waits for a vacuum before it keeps the saves out, so no flush
/// waits for the vacuum too.
#[test]
fn a_reorder_begins_its_save_once_no_vacuum_runs() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = indexing(&dir, Indexing::AtOnce);
    collection.upsert_bulk(&rows(1..51)).expect("test: rows");
    let recheck = Arc::clone(collection.storage.vector_storage.read().recheck());

    let save = recheck.begin_save().expect("test: a save under way");
    let reordering = collection.clone();
    let reorder = std::thread::spawn(move || reordering.reorder_for_locality());
    let deadline = Instant::now() + Duration::from_secs(20);
    while !collection.storage.index.is_renumbering() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    let waits_with_it = collection.storage.index.is_renumbering();
    drop(save);

    let reordered = reorder.join().expect("test: thread");
    reordered.expect("test: reorder");
    assert!(waits_with_it, "the reorder waits for the saves first");
}

/// Whatever keeps the file, here a directory of its name, keeps no
/// collection shut: each open compares again.
#[test]
fn a_request_that_cannot_be_removed_refuses_nothing() {
    let dir = tempfile::tempdir().expect("test: directory");
    drop(saved(&dir, Indexing::AtOnce));
    let path = dir.path().join("c");
    std::fs::create_dir(path.join(index_recheck::FILE)).expect("test: not a file");

    let collection = Collection::open(path).expect("test: open");
    collection.upsert(vec![row(1, 0.5)]).expect("test: write");
    collection.flush_full().expect("test: flush");
    collection.reorder_for_locality().expect("test: reorder");

    assert_eq!(differences(&collection), Vec::<String>::new());
}

/// The index's file is damaged: the open builds it again, and stops in the
/// save, the graph written and the generation that goes with it not.
#[test]
fn a_stop_in_the_save_of_an_index_built_again_leaves_every_row_on_its_vector() {
    let dir = tempfile::tempdir().expect("test: directory");
    drop(saved(&dir, Indexing::AtOnce));
    let path = std::fs::canonicalize(dir.path().join("c")).expect("test: path");
    drop(Collection::open(path.clone()).expect("test: the log emptied"));
    let vectors = path.join("native_hnsw.vectors");
    let file = std::fs::OpenOptions::new().write(true).open(vectors);
    file.and_then(|file| file.set_len(100)).expect("test: cut");

    let copy = tempfile::tempdir().expect("test: directory");
    let (from, to) = (path.clone(), copy.path().to_path_buf());
    let window = save_window::install(&path, move || copy_files(&from, &to));
    drop(Collection::open(path).expect("test: open"));
    drop(window);

    let opened = Collection::open(copy.path().to_path_buf()).expect("test: open");
    assert_right_after_a_stop(&opened, "saving");
}

/// As many rows stored as indexed, and not the same ones.
#[test]
fn a_row_added_is_found_though_another_was_deleted() {
    for compacted in [false, true] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = saved(&dir, Indexing::AtOnce);
        if compacted {
            compact(&collection);
        }
        collection.upsert(vec![row(100, 7.0)]).expect("test: added");
        collection.delete(&[1]).expect("test: deleted");

        assert_right_after_a_stop(&collection, &format!("compacted: {compacted}"));
    }
}

/// A compaction cannot read a row that waits to be indexed.
#[test]
fn a_waiting_row_that_cannot_be_read_is_indexed_by_the_next_open() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = saved(&dir, Indexing::Deferred(1_000));
    collection.upsert_bulk(&[row(1, 0.5)]).expect("test: write");
    let unread = merge_hooks::set_unreadable(&[1]);
    compact(&collection);
    drop(unread);

    let wrong = wrong_after_a_stop(&collection);
    assert_eq!(wrong, Vec::<String>::new());
}

/// The nodes of the graph, and those of them that wait to be linked.
fn nodes_and_waiting(collection: &Collection) -> (usize, usize) {
    let index = &collection.storage.index;
    let placed = index.mappings.iter().map(|(_, slot)| slot);
    let waiting = index.inner.read().unlinked_nodes(placed).len();
    (index.graph_vector_count(), waiting)
}

/// One vector for each of `ids`, whoever writes them.
fn same_rows(ids: std::ops::Range<u64>) -> Vec<crate::Point> {
    ids.map(|id| row(id, 1.0)).collect()
}

#[test]
fn two_writes_of_the_same_rows_place_each_once() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = indexing(&dir, Indexing::Queued(100_000));
    let other = collection.clone();
    let paused = pause_after_row_write(move || {
        other.upsert_bulk(&same_rows(1..3_001)).expect("test: rows");
    });
    let written = collection.upsert_bulk(&same_rows(1..3_001));
    written.expect("test: the same rows");
    drop(paused);

    assert_eq!(nodes_and_waiting(&collection), (6_000, 3_000));
}

#[test]
fn a_write_refused_over_waiting_rows_leaves_them_waiting() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = indexing(&dir, Indexing::Queued(100_000));
    collection
        .upsert_bulk(&same_rows(1..3_001))
        .expect("test: rows");
    let refusal = fault::fail_next_fsync(SPARSE_WAL);
    let refused: Vec<_> = (1..3_001).map(|id| sparse_row(id, 9.0)).collect();
    collection
        .upsert_bulk(&refused)
        .expect_err("test: the sparse WAL refuses");
    drop(refusal);

    assert_eq!(nodes_and_waiting(&collection), (3_000, 3_000));
}

#[test]
fn a_compaction_beside_a_write_indexes_none_of_its_rows() {
    for (how, waiting) in [(Indexing::AtOnce, 0), (Indexing::Queued(100_000), 3_000)] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = saved(&dir, how);
        let (before, _) = nodes_and_waiting(&collection);
        let other = collection.clone();
        let paused = pause_after_row_write(move || compact(&other));
        let written = collection.upsert_bulk(&same_rows(1_000..4_000));
        written.expect("test: rows");
        drop(paused);

        let expected = (before + 3_000, waiting);
        assert_eq!(nodes_and_waiting(&collection), expected, "{how:?}");
    }
}
