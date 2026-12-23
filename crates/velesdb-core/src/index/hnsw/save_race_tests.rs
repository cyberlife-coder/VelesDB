//! A save racing a vacuum reloads consistent (#2262), with the bounded
//! checker and the saving side that race it: a child of `index_tests`, whose
//! reload helpers it shares.

use super::{check_reload, racing_vector, DistanceMetric, HnswIndex, VacuumError};
use crate::index::VectorIndex;

/// A save never straddles a vacuum's swap (#2262): the swap renumbers under
/// the write guard, and a save copies the mappings and dumps the graph under
/// one read guard, so it persists the old numbering or the new, never the one
/// beside the other. Each round races one vacuum, which renumbers every id of
/// a fresh index, against saves in a loop, each into its own directory, so a
/// swap waiting on a save lands right after it.
///
/// A checker thread reloads each save as it comes and deletes it: the saves
/// reach it through a channel of `BACKLOG` slots, which blocks the saving loop
/// when the checker falls behind, so the saves on disk stay bounded however
/// long a vacuum runs on a slow runner.
#[test]
fn a_save_racing_a_vacuum_reloads_consistent() {
    const IDS: u64 = 1_000;
    const ROUNDS: usize = 10;
    const BACKLOG: usize = 8;
    let dir = tempfile::tempdir().unwrap();
    // The most save directories ever on disk at once, counted on disk.
    let mut peak = 0_usize;
    let (made, inconsistent) = std::thread::scope(|outer| {
        let (saves, received) = std::sync::mpsc::sync_channel::<RacedSave>(BACKLOG);
        let checker = outer.spawn(move || check_raced_saves(received, IDS));
        let mut next = 0_usize;
        for round in 0..ROUNDS {
            let index = racing_index(IDS);
            let mut saver = RacingSaver {
                dir: dir.path(),
                round,
                next: &mut next,
                peak: &mut peak,
                saves: &saves,
            };
            let vacuum = saver.save_while_vacuuming(&index);
            assert_eq!(vacuum, Ok(IDS as usize), "round {round}");
            // The positive control: a fresh index maps id `n` to slot `n`, so
            // a vacuum that left every id there would give the race nothing
            // to show.
            assert!(
                (0..IDS).any(|id| index.mappings.get_idx(id) != Some(id as usize)),
                "round {round}: the vacuum renumbered nothing"
            );
        }
        drop(saves);
        checker.join().expect("test: the checker panicked")
    });
    assert!(made >= ROUNDS, "{made} saves overlapped a vacuum");
    // `BACKLOG` queued, one being checked, one just written.
    assert!(
        peak <= BACKLOG + 2,
        "{peak} saves were on disk at once, over the bound of {}",
        BACKLOG + 2
    );
    assert!(
        inconsistent.is_empty(),
        "{} of the {made} saves made during a vacuum reloaded inconsistent \
         (round, misresolved ids and (tombstone count, dead slots), or error): \
         {inconsistent:?}",
        inconsistent.len()
    );
}

/// A fresh index holding ids `0..ids`, each at its own slot.
fn racing_index(ids: u64) -> HnswIndex {
    let index = HnswIndex::new(4, DistanceMetric::Euclidean).unwrap();
    for id in 0..ids {
        index.insert(id, &racing_vector(id, 0));
    }
    index
}

/// One save made while a vacuum ran: its round, its directory, and whether
/// it was written.
type RacedSave = (usize, std::path::PathBuf, std::io::Result<()>);

/// A save that reloaded inconsistent: its round, then its count of
/// misresolved ids and (tombstone count, dead slots), or the error.
type InconsistentSave = (usize, std::io::Result<(usize, (usize, usize))>);

/// The checker of [`a_save_racing_a_vacuum_reloads_consistent`]: reloads each
/// save it receives against ids `0..ids`, then deletes it, so the saves on
/// disk stay bounded by the channel. Returns how many saves came and those
/// that reloaded inconsistent.
fn check_raced_saves(
    received: std::sync::mpsc::Receiver<RacedSave>,
    ids: u64,
) -> (usize, Vec<InconsistentSave>) {
    let mut made = 0_usize;
    let mut inconsistent = Vec::new();
    for (round, path, saved) in received {
        made += 1;
        let own = |id, stored: Option<&[f32]>| stored == Some(racing_vector(id, 0).as_slice());
        match saved.and_then(|()| check_reload(&path, 0..ids, own)) {
            Ok((misresolved, (count, dead))) if misresolved.is_empty() && count == dead => {}
            outcome => {
                inconsistent.push((round, outcome.map(|(ids, counts)| (ids.len(), counts))));
            }
        }
        std::fs::remove_dir_all(&path).expect("test: remove a checked save");
    }
    (made, inconsistent)
}

/// The saving side of [`a_save_racing_a_vacuum_reloads_consistent`] for one
/// round.
struct RacingSaver<'a> {
    dir: &'a std::path::Path,
    round: usize,
    next: &'a mut usize,
    peak: &'a mut usize,
    saves: &'a std::sync::mpsc::SyncSender<RacedSave>,
}

impl RacingSaver<'_> {
    /// Saves `index` into a fresh directory after another while one vacuum
    /// runs, hands each save to the checker, and records the most save
    /// directories on disk at once. Returns the vacuum's result.
    fn save_while_vacuuming(&mut self, index: &HnswIndex) -> Result<usize, VacuumError> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let vacuumed = AtomicBool::new(false);
        let vacuum = std::thread::scope(|scope| {
            let vacuum = scope.spawn(|| {
                let result = index.vacuum();
                vacuumed.store(true, Ordering::Release);
                result
            });
            // Recorded, not asserted, like every check made while the vacuum
            // runs.
            while !vacuumed.load(Ordering::Acquire) {
                let path = self.dir.join(self.next.to_string());
                *self.next += 1;
                let saved = index.save(&path);
                let on_disk = std::fs::read_dir(self.dir)
                    .expect("test: list saves")
                    .count();
                *self.peak = (*self.peak).max(on_disk);
                self.saves
                    .send((self.round, path, saved))
                    .expect("test: the checker hung up");
            }
            vacuum.join()
        });
        vacuum.expect("test: the vacuuming thread panicked")
    }
}
