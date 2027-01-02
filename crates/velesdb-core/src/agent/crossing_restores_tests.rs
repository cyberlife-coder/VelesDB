//! A restore beside what another view of the memory does meanwhile, and under
//! the cap of its collections.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Barrier};

use tempfile::TempDir;

use super::error::AgentMemoryError;
use super::AgentMemory;
use crate::collection::graph::GraphEdge;
use crate::collection::write_hooks::{pause_after_delete_stores, pause_after_row_write};
use crate::config::{LimitsConfig, VelesConfig};
use crate::observer::DatabaseObserver;
use crate::{Database, Error};

const VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
const LATER: i64 = 4_000_000_000;

/// A database and where its memories are saved.
struct Saved {
    _dir: TempDir,
    snapshots: TempDir,
    db: Arc<Database>,
}

impl Saved {
    fn of(db: impl FnOnce(&std::path::Path) -> Database) -> Self {
        let dir = TempDir::new().expect("test: tempdir");
        Self {
            db: Arc::new(db(dir.path())),
            _dir: dir,
            snapshots: TempDir::new().expect("test: tempdir"),
        }
    }

    fn new() -> Self {
        Self::of(|path| Database::open(path).expect("test: database"))
    }

    fn capped(cap: usize) -> Self {
        let limits = LimitsConfig {
            max_vectors_per_collection: cap,
            ..LimitsConfig::default()
        };
        let config = VelesConfig {
            limits,
            ..VelesConfig::default()
        };
        Self::of(|path| Database::open_with_config(path, config).expect("test: database"))
    }

    fn view(&self) -> AgentMemory {
        let memory = AgentMemory::with_dimension(Arc::clone(&self.db), 4).expect("test: memory");
        memory.with_snapshots(self.snapshots.path().to_str().expect("test"), 50)
    }

    /// Makes the facts those of `ids`, and saves the memory.
    fn save(&self, ids: std::ops::Range<u64>) -> u64 {
        let memory = self.view();
        memory.semantic().clear().expect("test: cleared");
        store(&memory, ids);
        memory.snapshot().expect("test: a snapshot")
    }
}

fn store(memory: &AgentMemory, ids: std::ops::Range<u64>) {
    for id in ids {
        let stored = memory.semantic().store(id, "a fact", &VECTOR);
        stored.expect("test: a fact");
    }
}

fn facts(memory: &AgentMemory) -> Vec<u64> {
    let facts = memory.semantic().list_all().expect("test: the facts");
    facts.into_iter().map(|(id, _)| id).collect()
}

/// Runs `act` in another thread, to its end: what another view does while
/// this thread is in the middle of a write.
fn elsewhere(act: impl FnOnce() + Send + 'static) -> impl FnOnce() + 'static {
    move || std::thread::spawn(act).join().expect("test: elsewhere")
}

fn is_refused<T: std::fmt::Debug>(answer: Result<T, AgentMemoryError>) {
    let refused = answer.expect_err("test: a restore is under way");
    assert!(matches!(refused, AgentMemoryError::RestoreUnderWay));
}

/// Each restore removed what the other one had just written: none was left,
/// and both answered that it was done.
#[test]
fn a_restore_during_another_is_refused() {
    let saved = Saved::new();
    let (first, second) = (saved.save(0..5), saved.save(10..15));
    let (memory, other) = (saved.view(), saved.view());
    let crossing = pause_after_row_write(elsewhere(move || {
        is_refused(other.load_snapshot_version(second));
        is_refused(other.semantic().deserialize(b"[]"));
    }));
    memory.load_snapshot_version(first).expect("test: restored");
    drop(crossing);
    assert_eq!(facts(&memory), [0, 1, 2, 3, 4]);
    // The turn is given back.
    memory
        .load_snapshot_version(second)
        .expect("test: restored");
    assert_eq!(facts(&memory), [10, 11, 12, 13, 14]);
}

#[test]
fn restores_begun_at_once_leave_one_of_the_memories_whole() {
    let saved = Saved::new();
    let versions = [saved.save(0..20), saved.save(100..120)];
    for _ in 0..20 {
        let (together, restored) = (Barrier::new(2), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            let (saved, together, restored) = (&saved, &together, &restored);
            for version in versions {
                scope.spawn(move || {
                    let memory = saved.view();
                    together.wait();
                    match memory.load_snapshot_version(version) {
                        Ok(()) => drop(restored.fetch_add(1, Ordering::Relaxed)),
                        refused => is_refused(refused),
                    }
                });
            }
        });
        assert!(restored.into_inner() >= 1);
        let left = facts(&saved.view());
        let whole = [(0..20).collect::<Vec<u64>>(), (100..120).collect()];
        assert!(whole.contains(&left), "{left:?}");
    }
}

/// A snapshot of a memory half restored held what was never together.
#[test]
fn a_memory_being_restored_is_not_saved() {
    for after_the_rows in [true, false] {
        let saved = Saved::new();
        let version = saved.save(0..3);
        let memory = saved.view();
        store(&memory, 7..9);
        let other = saved.view();
        let save = elsewhere(move || {
            is_refused(other.snapshot());
            is_refused(other.semantic().serialize());
            is_refused(other.episodic().serialize());
            is_refused(other.procedural().serialize());
        });
        let crossing = if after_the_rows {
            pause_after_row_write(save)
        } else {
            pause_after_delete_stores(save)
        };
        memory
            .load_snapshot_version(version)
            .expect("test: restored");
        drop(crossing);
        assert_eq!(memory.snapshot().expect("test: saved"), version + 1);
    }
}

/// The rows that stay and those that go are both there for a while. That is no
/// reason to refuse a memory that fits.
#[test]
fn a_memory_over_half_its_cap_is_restored() {
    let saved = Saved::capped(10);
    let version = saved.save(0..6);
    let memory = saved.view();
    memory
        .load_snapshot_version(version)
        .expect("test: onto itself");
    assert_eq!(facts(&memory), [0, 1, 2, 3, 4, 5]);
    memory.semantic().clear().expect("test: cleared");
    store(&memory, 20..30);
    memory
        .load_snapshot_version(version)
        .expect("test: over others");
    assert_eq!(facts(&memory), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_memory_over_its_cap_is_refused_and_changes_nothing() {
    let large = Saved::new();
    store(&large.view(), 0..11);
    let bytes = large.view().semantic().serialize().expect("test: bytes");
    let small = Saved::capped(10);
    let memory = small.view();
    store(&memory, 50..52);
    let refused = memory.semantic().deserialize(&bytes);
    let refused = refused.expect_err("test: over the cap").to_string();
    assert!(refused.contains("max_vectors_per_collection"), "{refused}");
    assert_eq!(facts(&memory), [50, 51]);
}

/// A relation lost an end before it was written, and the memories behind it
/// were not restored.
#[test]
fn a_fact_removed_during_a_restore_takes_its_relations_only() {
    for by_a_sweep in [true, false] {
        let saved = Saved::new();
        let memory = saved.view();
        store(&memory, 1..4);
        for (to, label) in [(2, "GOES"), (3, "STAYS")] {
            let related = memory.semantic().relate(1, to, label, None);
            related.expect("test: a relation");
        }
        let recorded = memory.episodic().record(1, "saved", LATER, Some(&VECTOR));
        recorded.expect("test: an event");
        if by_a_sweep {
            memory.set_semantic_ttl(2, 0).expect("test: a TTL");
        }
        let version = memory.snapshot().expect("test: a snapshot");
        memory.episodic().delete(1).expect("test: deleted");

        let other = saved.view();
        let crossing = pause_after_row_write(elsewhere(move || {
            if by_a_sweep {
                let swept = other.auto_expire().expect("test: a sweep");
                assert_eq!(swept.semantic_expired, 1);
            } else {
                other.semantic().delete(2).expect("test: deleted");
            }
        }));
        memory
            .load_snapshot_version(version)
            .expect("test: restored");
        drop(crossing);
        assert_eq!(facts(&memory), [1, 3]);
        let relations = memory.semantic().relations(1).expect("test: relations");
        let labels: Vec<&str> = relations.iter().map(GraphEdge::label).collect();
        assert_eq!(labels, ["STAYS"]);
        let events = memory.episodic().recent(10, None).expect("test: events");
        assert_eq!(events.len(), 1);
    }
}

/// Restores while it is told of a write.
struct Restoring(
    parking_lot::Mutex<Option<AgentMemory>>,
    parking_lot::Mutex<std::sync::mpsc::Sender<bool>>,
);

impl DatabaseObserver for Restoring {
    fn on_upsert(&self, _: &str, _: usize) {
        // Taken out first: what follows tells this observer again.
        let Some(memory) = self.0.lock().take() else {
            return;
        };
        let refused = memory.load_latest_snapshot();
        let refused = matches!(refused, Err(AgentMemoryError::RestoreUnderWay));
        self.1.lock().send(refused).expect("test: heard");
    }
}

/// The observer is told from the thread that restores: one that restores in
/// turn, or saves, must get an answer and not wait for itself.
#[test]
fn an_observer_of_a_restore_is_answered() {
    let (told, answer) = channel();
    let observer = Arc::new(Restoring(
        parking_lot::Mutex::new(None),
        parking_lot::Mutex::new(told),
    ));
    let watched = Arc::clone(&observer) as Arc<dyn DatabaseObserver>;
    let saved =
        Saved::of(|path| Database::open_with_observer(path, watched).expect("test: database"));
    let version = saved.save(0..3);
    *observer.0.lock() = Some(saved.view());
    let memory = saved.view();
    memory
        .load_snapshot_version(version)
        .expect("test: restored");
    assert!(answer.recv().expect("test: an answer"));
    assert_eq!(facts(&memory), [0, 1, 2]);
}

/// A batch of rows that are there already was refused near the cap, whatever
/// wrote it.
#[test]
fn a_collection_at_its_cap_takes_what_adds_nothing() {
    use crate::{DistanceMetric, Point};
    let saved = Saved::capped(3);
    let db = &saved.db;
    db.create_collection("v", 4, DistanceMetric::Cosine)
        .expect("test: collection");
    let rows = db.get_vector_collection("v").expect("test: collection");
    let point = |id| Point::new(id, VECTOR.to_vec(), None);
    let of = |ids: &[u64]| ids.iter().copied().map(point).collect::<Vec<_>>();
    rows.upsert(of(&[1, 2])).expect("test: two rows");
    // One more, given twice.
    rows.upsert(of(&[1, 3, 3])).expect("test: the third");
    rows.upsert(of(&[1, 2, 3])).expect("test: again");
    rows.upsert_bulk(&of(&[3, 2, 1])).expect("test: in bulk");
    let raw = rows.upsert_bulk_from_raw(&VECTOR, &[2], 4, None);
    raw.expect("test: from a buffer");
    for refused in [
        rows.upsert(of(&[1, 4])),
        rows.upsert_bulk(&of(&[4])).map(drop),
        rows.upsert_bulk_from_raw(&VECTOR, &[4], 4, None).map(drop),
    ] {
        let refused = refused.expect_err("test: a fourth row");
        assert!(matches!(refused, Error::GuardRail { .. }), "{refused}");
    }
    assert_eq!(rows.len(), 3);

    db.create_metadata_collection("m").expect("test: metadata");
    let metadata = db.get_metadata_collection("m").expect("test: metadata");
    let entry = |id: u64| Point::metadata_only(id, serde_json::json!({ "n": id }));
    let three = || (1..=3).map(entry).collect::<Vec<_>>();
    metadata.upsert(three()).expect("test: three rows");
    metadata.upsert(three()).expect("test: again");
    metadata
        .upsert(vec![entry(4)])
        .expect_err("test: a fourth row");
    assert_eq!(metadata.len(), 3);
}
