//! Saves racing a vacuum, writes and batch inserts reload consistent (#2262).
//! One race loop and one bounded checker serve every test here: a child of
//! `index_tests`, whose reload helpers and fixtures it shares.

use super::{
    a_round_passes, check_reload, insert_wide_batch, racing_vector, wide_index_with_base,
    wide_vector, DistanceMetric, HnswIndex,
};
use crate::index::VectorIndex;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender};

/// A save never straddles a vacuum's swap (#2262): the swap renumbers under
/// the write guard, and a save copies the mappings and dumps the graph under
/// one read guard, so it persists the old numbering or the new, never the one
/// beside the other. Each round races one vacuum, which renumbers every id of
/// a fresh index, against saves in a loop, so a swap waiting on a save lands
/// right after it.
#[test]
fn a_save_racing_a_vacuum_reloads_consistent() {
    const IDS: u64 = 1_000;
    const ROUNDS: usize = 10;
    let own = |id, stored: Option<&[f32]>| stored == Some(racing_vector(id, 0).as_slice());
    let raced = race_saves(0..IDS, own, |saver| {
        for round in 0..ROUNDS {
            let index = racing_index(IDS);
            let mut vacuum = None;
            saver.save_beside(&index, |_| vacuum = Some(index.vacuum()));
            assert_eq!(vacuum, Some(Ok(IDS as usize)), "round {round}");
            // The positive control: a fresh index maps id `n` to slot `n`, so
            // a vacuum that left every id there would give the race nothing
            // to show.
            assert!(
                (0..IDS).any(|id| index.mappings.get_idx(id) != Some(id as usize)),
                "round {round}: the vacuum renumbered nothing"
            );
        }
    });
    assert!(
        raced.made >= ROUNDS,
        "{} saves overlapped a vacuum",
        raced.made
    );
    raced.assert_consistent("a vacuum");
}

/// Writes racing a save never tear it (#2262): every reload resolves each id
/// to one of its own vectors, and counts every slot no id names as a
/// tombstone. A save that dumps the graph, then reads the mappings one map
/// after the other, saves an id on a slot the saved graph never held when an
/// insert or upsert lands after the dump, and two maps that disagree when a
/// write lands between the two reads. One thread saves in a loop, each save
/// into its own directory, while this one makes the writes
/// `write_beside_vacuums` makes: upserts, deletes and inserts.
#[test]
fn writes_racing_a_save_reload_consistent() {
    // As in `writes_racing_a_vacuum_survive_it`: ids below WRITES are
    // upserted, the next WRITES deleted, the next WRITES left alone; BASE
    // onwards are inserted during the race.
    const WRITES: u64 = 300;
    const BASE: u64 = 3 * WRITES;
    let index = HnswIndex::new(4, DistanceMetric::Euclidean).unwrap();
    for id in 0..BASE {
        index.insert(id, &racing_vector(id, 0));
    }
    let own = |id, stored: Option<&[f32]>| is_a_raced_write(id, stored, WRITES);
    let mut stalled = false;
    let raced = race_saves(0..BASE + WRITES, own, |saver| {
        saver.save_beside(&index, |a_save_passes| {
            for n in 0..WRITES {
                if n % 50 == 0 && !a_save_passes() {
                    stalled = true;
                    break;
                }
                index.insert(n, &racing_vector(n, 1));
                index.remove(WRITES + n);
                index.insert(BASE + n, &racing_vector(BASE + n, 0));
            }
        });
    });
    assert!(!stalled, "the saving thread stopped making rounds");
    raced.assert_consistent("writes");
}

/// Whether `stored` is a state the writes of
/// [`writes_racing_a_save_reload_consistent`] leave `id` in: upserted ids stay
/// live throughout, on either vector; deleted and inserted ones may be absent,
/// never on another vector; the rest never move.
fn is_a_raced_write(id: u64, stored: Option<&[f32]>, writes: u64) -> bool {
    let is = |version| stored == Some(racing_vector(id, version).as_slice());
    match id / writes {
        0 => is(0) || is(1),
        1 | 3 => stored.is_none() || is(0),
        _ => is(0),
    }
}

/// Batch inserts racing a save never tear its graph files (#2262): every save
/// reloads, each id on its own vector. `file_dump` wrote the vectors file,
/// released the arena's lock, then wrote the graph file. A batch reserves its
/// graph capacity, then waits on the arena's write lock; one waiting when the
/// vectors file was done pushed nodes that file does not hold and linked them
/// into saved nodes while the graph file was written, without the layers lock
/// the graph file's writer holds, and the load refused the save. Vectors of
/// `WIDE` dimensions make the vectors file slow enough to write that a batch
/// is often waiting when it ends.
#[test]
fn batch_inserts_racing_a_save_reload_consistent() {
    const BASE: u64 = 4_000;
    // At least 100: smaller batches go through single inserts.
    const BATCH: u64 = 200;
    const BATCHES: u64 = 40;
    let index = wide_index_with_base(BASE);
    let own = |id, stored: Option<&[f32]>| {
        (id >= BASE && stored.is_none()) || stored == Some(wide_vector(id).as_slice())
    };
    let mut stalled = false;
    let mut placed = 0;
    let raced = race_saves(0..BASE + BATCHES * BATCH, own, |saver| {
        saver.save_beside(&index, |a_save_passes| {
            for n in 0..BATCHES {
                if n % 5 == 0 && !a_save_passes() {
                    stalled = true;
                    break;
                }
                placed += insert_wide_batch(&index, BASE + n * BATCH, BATCH);
            }
        });
    });
    assert!(!stalled, "the saving thread stopped making rounds");
    assert_eq!(u64::try_from(placed), Ok(BATCHES * BATCH), "vectors placed");
    raced.assert_consistent("batch inserts");
}

/// A fresh index holding ids `0..ids`, each at its own slot.
fn racing_index(ids: u64) -> HnswIndex {
    let index = HnswIndex::new(4, DistanceMetric::Euclidean).unwrap();
    for id in 0..ids {
        index.insert(id, &racing_vector(id, 0));
    }
    index
}

/// How many written saves wait for the checker before the saving loop blocks.
const BACKLOG: usize = 8;

/// The most saves ever on disk at once: `BACKLOG` waiting, one being checked,
/// one just written.
const MOST_ON_DISK: usize = BACKLOG + 2;

/// One save made during a race: its directory, and whether it was written.
type RacedSave = (PathBuf, std::io::Result<()>);

/// What a race left: how many saves were made, the most on disk at once, and
/// what is wrong with each one that failed or reloaded inconsistent.
struct Raced {
    made: usize,
    peak: usize,
    torn: Vec<String>,
}

impl Raced {
    /// Asserts that every save made during `what` reloaded consistent, and
    /// that the saves on disk stayed bounded.
    fn assert_consistent(&self, what: &str) {
        assert!(
            self.peak <= MOST_ON_DISK,
            "{} saves were on disk at once, over the bound of {MOST_ON_DISK}",
            self.peak
        );
        assert!(
            self.torn.is_empty(),
            "{} of the {} saves made during {what} reloaded torn: {:?}",
            self.torn.len(),
            self.made,
            self.torn
        );
    }
}

/// Runs `race`, which saves through the [`RacingSaver`] it gets, while a
/// checker thread reloads each save over `ids` with `own` as it comes and
/// deletes it. The saves reach the checker through a channel of [`BACKLOG`]
/// slots, which blocks the saving loop when the checker falls behind, so the
/// saves on disk stay bounded however long a race lasts on a slow machine.
fn race_saves(
    ids: std::ops::Range<u64>,
    own: impl Fn(u64, Option<&[f32]>) -> bool + Copy + Send,
    race: impl FnOnce(&mut RacingSaver<'_>),
) -> Raced {
    let dir = tempfile::tempdir().unwrap();
    let (saves, received) = std::sync::mpsc::sync_channel(BACKLOG);
    std::thread::scope(|scope| {
        let checker = scope.spawn(move || torn_saves(received, &ids, own));
        let mut saver = RacingSaver {
            dir: dir.path(),
            made: 0,
            peak: 0,
            saves,
        };
        race(&mut saver);
        let (made, peak) = (saver.made, saver.peak);
        // Hangs up the channel, which ends the checker.
        drop(saver);
        let torn = checker.join().expect("test: the checker panicked");
        Raced { made, peak, torn }
    })
}

/// The checker of [`race_saves`]: the saves among `received` that failed, or
/// whose reload `check_reload` faults over `ids` with `own`, each described by
/// its path and what went wrong. Deletes each save once checked.
fn torn_saves(
    received: Receiver<RacedSave>,
    ids: &std::ops::Range<u64>,
    own: impl Fn(u64, Option<&[f32]>) -> bool + Copy,
) -> Vec<String> {
    let mut torn = Vec::new();
    for (path, saved) in received {
        match saved.and_then(|()| check_reload(&path, ids.clone(), own)) {
            Ok((ids, (count, dead))) if ids.is_empty() && count == dead => {}
            Ok((ids, counts)) => torn.push(format!(
                "{}: {} ids misresolved (first {:?}), (tombstone count, dead slots) {counts:?}",
                path.display(),
                ids.len(),
                ids.first()
            )),
            Err(e) => torn.push(format!("{}: {e}", path.display())),
        }
        // A save that failed may have left no directory.
        if path.exists() {
            std::fs::remove_dir_all(&path).expect("test: remove a checked save");
        }
    }
    torn
}

/// The saving side of [`race_saves`].
struct RacingSaver<'a> {
    dir: &'a Path,
    made: usize,
    peak: usize,
    saves: SyncSender<RacedSave>,
}

impl RacingSaver<'_> {
    /// Saves `index` in a loop, each save into its own directory, while
    /// `write` runs on this thread. `write` gets a checkpoint that waits for a
    /// save to finish and returns `false` if the saving thread ended first. It
    /// must record what it checks, not assert it: a panic would leave the
    /// saving thread looping, and the scope waiting on it for ever.
    fn save_beside(&mut self, index: &HnswIndex, write: impl FnOnce(&dyn Fn() -> bool)) {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::Barrier;

        let writing = AtomicBool::new(true);
        let start = Barrier::new(2);
        let rounds = AtomicU32::new(0);
        let saver = std::thread::scope(|scope| {
            let saver = scope.spawn(|| {
                start.wait();
                while writing.load(Ordering::Acquire) {
                    self.save(index);
                    rounds.fetch_add(1, Ordering::AcqRel);
                }
            });
            start.wait();
            write(&|| a_round_passes(&rounds, &saver));
            writing.store(false, Ordering::Release);
            saver.join()
        });
        saver.expect("test: the saving thread panicked");
    }

    /// Saves `index` into the next directory, records how many saves are on
    /// disk, and hands this one to the checker.
    fn save(&mut self, index: &HnswIndex) {
        let path = self.dir.join(self.made.to_string());
        self.made += 1;
        let saved = index.save(&path);
        let on_disk = std::fs::read_dir(self.dir)
            .expect("test: list saves")
            .count();
        self.peak = self.peak.max(on_disk);
        self.saves
            .send((path, saved))
            .expect("test: the checker hung up");
    }
}
