//! Two writes of one row: the index ends with the vector storage holds,
//! whichever write reaches it last.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use crate::collection::core::write_hooks::{pause_after_delete_stores, pause_after_row_write};
use crate::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::{ChangeLog, VectorStorage};

type Write = (&'static str, fn(&Collection, f32));

/// Every write that stores a vector, then indexes it: the row 1 at `at`.
const WRITES: [Write; 3] = [
    ("upsert", |c, at| {
        c.upsert(vec![point(at)]).expect("test: upsert");
    }),
    ("upsert_bulk", |c, at| {
        c.upsert_bulk(&[point(at)]).expect("test: bulk");
    }),
    ("upsert_bulk_from_raw", |c, at| {
        c.upsert_bulk_from_raw(&[at, 0.0], &[1], 2, None)
            .expect("test: raw");
    }),
];

fn point(at: f32) -> Point {
    Point::new(1, vec![at, 0.0], None)
}

fn collection(dir: &tempfile::TempDir, queued: bool) -> Collection {
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    if queued {
        let config = AsyncIndexBuilderConfig::default();
        collection
            .apply_advanced_config(None, None, Some(Some(config)))
            .expect("test: async builder");
    }
    collection
}

/// What the index alone answers for the row 1 at the origin.
fn indexed(collection: &Collection) -> Vec<(u64, f32)> {
    let quality = crate::SearchQuality::Balanced;
    let index = &collection.storage.index;
    let rows = index.search_with_quality(&[0.0, 0.0], 5, quality);
    let rows = rows.expect("test: index search");
    rows.into_iter().map(|row| (row.id, row.score)).collect()
}

#[test]
fn the_index_ends_with_the_vector_stored_last() {
    for (name, write) in WRITES {
        for queued in [false, true] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = collection(&dir, queued);
            let other = collection.clone();
            let paused = pause_after_row_write(move || write(&other, 2.0));
            write(&collection, 1.0);
            drop(paused);
            collection.flush_full().expect("test: flush");

            assert_eq!(indexed(&collection), [(1, 2.0)], "{name}, queued: {queued}");
        }
    }
}

#[test]
fn the_index_holds_no_row_deleted_before_its_write_indexed_it() {
    for (name, write) in WRITES {
        for queued in [false, true] {
            let dir = tempfile::tempdir().expect("test: directory");
            let collection = collection(&dir, queued);
            let other = collection.clone();
            let paused = pause_after_row_write(move || {
                other.delete(&[1]).expect("test: delete");
            });
            write(&collection, 1.0);
            drop(paused);
            collection.flush_full().expect("test: flush");

            assert_eq!(indexed(&collection), [], "{name}, queued: {queued}");
            assert_eq!(collection.storage.index.len(), 0, "{name}, {queued}");
        }
    }
}

/// How a collection indexes what it stores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Indexing {
    AtOnce,
    /// Buffered until this many rows wait.
    Deferred(usize),
    /// Placed, then linked once this many rows wait.
    Queued(usize),
}

pub(super) const EVERY_INDEXING: [Indexing; 3] = [
    Indexing::AtOnce,
    Indexing::Deferred(1_000),
    Indexing::Queued(1_000),
];

pub(super) fn indexing(dir: &tempfile::TempDir, indexing: Indexing) -> Collection {
    let collection = collection(dir, false);
    let (deferred, queued) = match indexing {
        Indexing::AtOnce => (None, None),
        Indexing::Deferred(merge_threshold) => {
            let config = DeferredIndexerConfig {
                enabled: true,
                merge_threshold,
                max_buffer_age_ms: 3_600_000,
            };
            (Some(Some(config)), None)
        }
        Indexing::Queued(merge_threshold) => {
            let config = AsyncIndexBuilderConfig {
                merge_threshold,
                ..AsyncIndexBuilderConfig::default()
            };
            (None, Some(Some(config)))
        }
    };
    collection
        .apply_advanced_config(None, deferred, queued)
        .expect("test: indexing");
    collection
}

pub(super) fn row(id: u64, at: f32) -> Point {
    Point::new(id, vec![at, 0.0], None)
}

/// The rows `ids`, each at the distance of its rank.
pub(super) fn rows(ids: std::ops::Range<u64>) -> Vec<Point> {
    let ranks = (1_u16..).map(f32::from);
    ids.zip(ranks).map(|(id, at)| row(id, at)).collect()
}

/// The ids whose stored vector the index does not hold, or the reverse.
pub(super) fn differences(collection: &Collection) -> Vec<String> {
    let vectors = collection.storage.vector_storage.read();
    let index = &collection.storage.index;
    let inner = index.inner.read();
    let mut different = Vec::new();
    for id in vectors.ids() {
        let stored = vectors.retrieve(id).expect("test: read");
        let slot = index.mappings.get_idx(id);
        let held = slot.and_then(|slot| {
            inner.with_contiguous_vectors(|all| all.get(slot).map(<[f32]>::to_vec))
        });
        if held != stored {
            different.push(format!("{id}: stored {stored:?}, indexed {held:?}"));
        } else if !inner.unlinked_nodes(slot).is_empty() {
            different.push(format!("{id}: not linked"));
        }
    }
    let gone = index
        .mappings
        .iter()
        .filter(|&(id, _)| !vectors.contains(id));
    different.extend(gone.map(|(id, _)| format!("{id}: indexed, not stored")));
    drop(inner);
    drop(vectors);
    different
}

/// The nearest row a search finds, then what differs once all is indexed.
fn assert_first_and_index(collection: &Collection, first: (u64, f32), case: &str) {
    let page = collection.search(&[0.0, 0.0], 1).expect("test: search");
    let found: Vec<_> = page.iter().map(|hit| (hit.point.id, hit.score)).collect();
    assert_eq!(found, [first], "{case}");
    collection.flush_full().expect("test: flush");
    assert_eq!(differences(collection), Vec::<String>::new(), "{case}");
}

pub(super) const SPARSE_WAL: &str = "sparse WAL";

pub(super) fn sparse_row(id: u64, at: f32) -> Point {
    let sparse = SparseVector::new(vec![(7, 1.0)]);
    let sparse = BTreeMap::from([(String::new(), sparse)]);
    Point::with_sparse(id, vec![at, 0.0], None, Some(sparse))
}

/// Writes the row 1 at 9 and has its sparse WAL refuse it; `meanwhile` runs
/// between the two.
pub(super) fn write_refused(collection: &Collection, meanwhile: impl FnOnce() + 'static) {
    let stored = fault::run_once_at(SPARSE_WAL, fault::At::LengthRead, meanwhile);
    let refusal = fault::fail_next_fsync(SPARSE_WAL);
    collection
        .upsert_bulk(&[sparse_row(1, 9.0)])
        .expect_err("test: the sparse WAL refuses");
    drop((stored, refusal));
}

/// A write ends while another of its row is stored, which is then refused.
#[test]
fn the_index_keeps_no_vector_of_a_refused_write() {
    for how in EVERY_INDEXING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        collection.upsert_bulk(&rows(2..50)).expect("test: rows");
        collection.flush().expect("test: flush");
        let (is_stored, stored) = mpsc::channel();
        let (answer, answered) = mpsc::channel::<()>();
        let other = collection.clone();
        let (started, refused) = mpsc::channel();
        let paused = pause_after_row_write(move || {
            let write = std::thread::spawn(move || {
                write_refused(&other, move || {
                    is_stored.send(()).expect("test: stored");
                    answered.recv().expect("test: answer");
                });
            });
            started.send(write).expect("test: thread");
            stored.recv().expect("test: stored");
        });
        collection.upsert_bulk(&[row(1, 0.5)]).expect("test: write");
        drop(paused);
        answer.send(()).expect("test: answer");
        let refused = refused.recv().expect("test: thread");
        refused.join().expect("test: refused write");

        assert_first_and_index(&collection, (1, 0.5), &format!("{how:?}"));
    }
}

/// A merge of the deferred rows indexes the vector of a write then refused.
#[test]
fn a_merge_beside_a_refused_write_leaves_the_vector_stored() {
    let dir = tempfile::tempdir().expect("test: directory");
    let collection = indexing(&dir, Indexing::Deferred(2));
    collection.upsert_bulk(&[row(1, 1.0)]).expect("test: row");
    let other = collection.clone();
    write_refused(&collection, move || {
        let merge = std::thread::spawn(move || {
            other.upsert_bulk(&[row(2, 2.0)]).expect("test: merge");
        });
        merge.join().expect("test: merge");
    });

    assert_first_and_index(&collection, (1, 1.0), "merged");
}

/// A row deleted, then stored again before the delete returned.
#[test]
fn a_row_stored_again_beside_its_delete_is_found() {
    for how in EVERY_INDEXING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        collection.upsert(rows(1..50)).expect("test: rows");
        collection.flush().expect("test: flush");
        let other = collection.clone();
        let paused = pause_after_delete_stores(move || {
            other.upsert_bulk(&[row(1, 0.5)]).expect("test: write");
        });
        collection.delete(&[1]).expect("test: delete");
        drop(paused);

        assert_first_and_index(&collection, (1, 0.5), &format!("{how:?}"));
    }
}

/// Another write of other rows, more than a change log names, does not make
/// a bulk write index its rows before their turn.
#[test]
fn a_large_write_beside_another_leaves_the_rows_of_both_waiting() {
    let expected = [
        (Indexing::Deferred(100_000), 0),
        (Indexing::Queued(100_000), 7_097),
    ];
    for (how, slots) in expected {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        let other = collection.clone();
        let capacity = u64::try_from(ChangeLog::CAPACITY).expect("test: capacity");
        let paused = pause_after_row_write(move || {
            let more = rows(100_000..100_001 + capacity);
            other.upsert_bulk(&more).expect("test: other rows");
        });
        collection.upsert_bulk(&rows(1..3_001)).expect("test: rows");
        drop(paused);

        let index = &collection.storage.index;
        assert_eq!(index.graph_vector_count(), slots, "{how:?}");
        let placed = index.mappings.iter().map(|(_, slot)| slot);
        let waiting = index.inner.read().unlinked_nodes(placed).len();
        assert_eq!(waiting, slots, "{how:?}");
        assert_first_and_index(&collection, (1, 1.0), &format!("{how:?}"));
    }
}

/// A copy of the files of `collection` as they are now, opened: what an open
/// finds after the process stopped here.
pub(super) fn opened_after_a_stop(collection: &Collection, copy: &tempfile::TempDir) -> Collection {
    copy_files(&collection.storage.path, copy.path());
    Collection::open(copy.path().to_path_buf()).expect("test: open")
}

pub(super) fn copy_files(from: &std::path::Path, to: &std::path::Path) {
    for entry in std::fs::read_dir(from).expect("test: files") {
        let entry = entry.expect("test: file");
        if entry.file_type().expect("test: kind").is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name())).expect("test: copy");
        }
    }
}

/// Compaction empties the vector log while a row waits to be indexed.
#[test]
fn a_stop_after_a_compaction_leaves_no_waiting_row_stale() {
    for how in EVERY_INDEXING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        collection.upsert_bulk(&rows(1..51)).expect("test: rows");
        collection.delete(&[50]).expect("test: delete");
        collection.flush_full().expect("test: flush");
        collection.upsert_bulk(&[row(1, 0.5)]).expect("test: write");
        collection.compact_vector_storage().expect("test: compact");

        let copy = tempfile::tempdir().expect("test: directory");
        let opened = opened_after_a_stop(&collection, &copy);
        assert_first_and_index(&opened, (1, 0.5), &format!("{how:?}"));
    }
}

/// The same while a write has stored its row and not indexed it.
#[test]
fn a_stop_after_a_compaction_beside_a_write_leaves_its_row_indexed() {
    for how in EVERY_INDEXING {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        collection.upsert_bulk(&rows(1..51)).expect("test: rows");
        collection.delete(&[50]).expect("test: delete");
        collection.flush_full().expect("test: flush");
        let other = collection.clone();
        let paused = pause_after_row_write(move || {
            other.compact_vector_storage().expect("test: compact");
        });
        collection.upsert_bulk(&[row(1, 0.5)]).expect("test: write");
        drop(paused);

        let copy = tempfile::tempdir().expect("test: directory");
        let opened = opened_after_a_stop(&collection, &copy);
        assert_first_and_index(&opened, (1, 0.5), &format!("{how:?}"));
    }
}

/// Numbers below `n`, from a seed.
struct Draw(u64);

impl Draw {
    fn below(&mut self, n: u16) -> u16 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u16::try_from(self.0 % u64::from(n)).expect("test: below n")
    }

    fn row(&mut self) -> Point {
        let id = u64::from(self.below(12));
        // One id in four is more than a bitmap holds.
        let id = if id % 4 == 3 { id + (1 << 33) } else { id };
        row(id, 1.0 + f32::from(self.below(9_000)) / 100.0)
    }
}

fn write_one(collection: &Collection, draw: &mut Draw) {
    let count = 1 + draw.below(8);
    let rows: Vec<Point> = (0..count).map(|_| draw.row()).collect();
    let ids: Vec<u64> = rows.iter().map(|row| row.id).collect();
    match draw.below(8) {
        0 | 1 => collection.upsert(rows).expect("test: upsert"),
        2 | 3 => drop(collection.upsert_bulk(&rows).expect("test: bulk")),
        4 => {
            let flat: Vec<f32> = rows.iter().flat_map(|row| row.vector.clone()).collect();
            let written = collection.upsert_bulk_from_raw(&flat, &ids, 2, None);
            written.expect("test: raw");
        }
        5 | 6 => collection.delete(&ids).expect("test: delete"),
        _ => {
            let refusal = fault::fail_next_fsync(SPARSE_WAL);
            let rows: Vec<Point> = rows.iter().map(|r| sparse_row(r.id, r.vector[0])).collect();
            let refused = collection.upsert_bulk(&rows);
            refused.expect_err("test: the sparse WAL refuses");
            drop(refusal);
        }
    }
}

/// Six threads write, delete and are refused over the same twelve rows while
/// the index is flushed, compacted and rebuilt.
#[test]
fn the_index_ends_on_what_is_stored_whatever_ran_together() {
    for how in [Indexing::AtOnce, Indexing::Deferred(7), Indexing::Queued(7)] {
        let dir = tempfile::tempdir().expect("test: directory");
        let collection = indexing(&dir, how);
        collection.upsert_bulk(&rows(100..400)).expect("test: rows");
        let stop = AtomicBool::new(false);
        std::thread::scope(|threads| {
            let (collection, stop) = (&collection, &stop);
            for seed in 1..=6 {
                threads.spawn(move || {
                    let mut draw = Draw(seed * 0x9E37_79B9);
                    while !stop.load(Ordering::Relaxed) {
                        write_one(collection, &mut draw);
                    }
                });
            }
            threads.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    collection.flush().expect("test: flush");
                    collection.vacuum_hnsw_index().expect("test: vacuum");
                    collection.compact_vector_storage().expect("test: compact");
                }
            });
            std::thread::sleep(Duration::from_millis(1_500));
            stop.store(true, Ordering::Relaxed);
        });
        let stored = collection.storage.vector_storage.read().len();
        let found = collection
            .search(&[0.0, 0.0], stored)
            .expect("test: search");
        assert_eq!(found.len(), stored, "{how:?}");
        collection.flush_full().expect("test: flush");
        assert_eq!(differences(&collection), Vec::<String>::new(), "{how:?}");
    }
}
