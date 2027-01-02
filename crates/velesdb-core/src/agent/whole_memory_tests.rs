//! The facts and the events as one: a snapshot, a restore and a consolidation
//! each take both collections, and none of them sees the other half done.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;

use super::snapshot::{save_snapshot_to_file, MemoryState};
use super::{AgentMemory, EvictionConfig};
use crate::collection::write_hooks::{
    pause_after_delete_stores, pause_after_row_write, pause_before_text_wal,
};
use crate::index::wal_framing::fault::{fail_fsync_after, fail_next_fsync};
use crate::observer::DatabaseObserver;
use crate::storage::{PAYLOAD_LOG, VECTOR_LOG};
use crate::{Database, Point};

const VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

/// A view of `db` that makes facts of the events older than a second.
fn view(db: &Arc<Database>) -> AgentMemory {
    let memory = AgentMemory::with_dimension(Arc::clone(db), 4).expect("test: memory");
    memory.with_eviction_config(EvictionConfig {
        consolidation_age_threshold: 1,
        min_confidence_threshold: 0.0,
        ..EvictionConfig::default()
    })
}

fn fresh() -> (TempDir, Arc<Database>, AgentMemory) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    let memory = view(&db);
    (dir, db, memory)
}

fn store(memory: &AgentMemory, id: u64, content: &str) {
    let stored = memory.semantic().store(id, content, &VECTOR);
    stored.expect("test: a fact");
}

fn record(memory: &AgentMemory, id: u64, event: &str) {
    let recorded = memory.episodic().record(id, event, 10, Some(&VECTOR));
    recorded.expect("test: an event");
}

fn facts(memory: &AgentMemory) -> Vec<(u64, String)> {
    memory.semantic().list_all().expect("test: the facts")
}

fn events(memory: &AgentMemory) -> Vec<(u64, String)> {
    let events = memory.episodic().recent(100, None);
    let events = events.expect("test: the events").into_iter();
    events.map(|(id, event, _)| (id, event)).collect()
}

fn rows(of: &[(u64, &str)]) -> Vec<(u64, String)> {
    of.iter()
        .map(|(id, text)| (*id, (*text).to_owned()))
        .collect()
}

/// A section holding `points`, and nothing else.
fn section(points: &[Point]) -> Vec<u8> {
    let section = json!({ "points": points, "edges": [] });
    serde_json::to_vec(&section).expect("test: a section")
}

fn event(id: u64, vector: Vec<f32>, expiry: &Value) -> Point {
    let fields = json!({ "description": "old", "timestamp": 1, "_veles_expires_at": expiry });
    Point::new(id, vector, Some(fields))
}

/// A memory that holds fact 7 and event 7, over a snapshot with a fact and
/// this section of events.
fn over_a_snapshot(episodic: Vec<u8>) -> (TempDir, TempDir, AgentMemory) {
    let (_dir, _db, source) = fresh();
    store(&source, 1, "saved");
    let state = MemoryState {
        semantic: source.semantic().serialize().expect("test"),
        episodic,
        procedural: source.procedural().serialize().expect("test"),
        ttl: Vec::new(),
    };
    let snapshots = TempDir::new().expect("test: tempdir");
    let file = snapshots.path().join("snapshot_00000001.vamm");
    save_snapshot_to_file(file, &state).expect("test: a snapshot");

    let (dir, _db, memory) = fresh();
    let memory = memory.with_snapshots(snapshots.path().to_str().expect("test"), 5);
    store(&memory, 7, "mine");
    record(&memory, 7, "mine too");
    (dir, snapshots, memory)
}

/// The facts were replaced before the events were read.
#[test]
fn a_snapshot_with_a_section_that_is_refused_changes_no_memory() {
    let short = section(&[event(2, vec![1.0], &Value::Null)]);
    for episodic in [b"{{{".to_vec(), short] {
        let (_dir, _snapshots, memory) = over_a_snapshot(episodic);
        memory.load_latest_snapshot().expect_err("test: refused");
        assert_eq!(facts(&memory), rows(&[(7, "mine")]));
        assert_eq!(events(&memory), rows(&[(7, "mine too")]));
    }
}

/// An earlier version stored, and saved, an expiry that is no number. The row
/// is restored, and never expires, as it never did.
#[test]
fn a_snapshot_with_an_expiry_that_is_no_number_is_restored() {
    for expiry in [json!("never"), json!(true), json!({ "at": 5 })] {
        let saved = section(&[event(2, VECTOR.to_vec(), &expiry)]);
        let (_dir, _snapshots, memory) = over_a_snapshot(saved);
        memory.load_latest_snapshot().expect("test: restored");
        assert_eq!(facts(&memory), rows(&[(1, "saved")]));
        assert_eq!(events(&memory), rows(&[(2, "old")]));
        let events = memory.episodic().store.collection().expect("test");
        let row = events.get(&[2]).pop().flatten().expect("test: event 2");
        let payload = row.payload.expect("test: a payload");
        assert_eq!(payload.get("_veles_expires_at"), None, "{expiry}");
    }
}

fn relations(memory: &AgentMemory) -> Vec<(u64, String, u64)> {
    let of = |id| memory.semantic().relations(id).expect("test: relations");
    let edges = (1..=5).flat_map(of);
    edges
        .map(|edge| (edge.source(), edge.label().to_owned(), edge.target()))
        .collect()
}

/// Facts 2 to 5 with relations of their own, and the section of facts 1 to 3.
fn to_replace() -> (TempDir, AgentMemory, Vec<u8>) {
    let (_dir, _db, source) = fresh();
    for id in 1..=3 {
        store(&source, id, "new");
    }
    for (from, label, to) in [(1, "A", 2), (2, "B", 3)] {
        let related = source.semantic().relate(from, to, label, None);
        related.expect("test: a relation");
    }
    let saved = source.semantic().serialize().expect("test: a section");

    let (dir, _db, memory) = fresh();
    for id in 2..=5 {
        store(&memory, id, "old");
    }
    for (from, to) in [(2, 3), (4, 5)] {
        let related = memory.semantic().relate(from, to, "OLD", None);
        related.expect("test: a relation");
    }
    (dir, memory, saved)
}

fn is_the_saved_one(memory: &AgentMemory) {
    assert_eq!(facts(memory), rows(&[(1, "new"), (2, "new"), (3, "new")]));
    let saved = [(1, "A".to_owned(), 2), (2, "B".to_owned(), 3)];
    assert_eq!(relations(memory), saved);
}

/// What is not in the section goes: facts, relations between facts that stay,
/// and a payload without a vector, which is no fact.
#[test]
fn a_restored_memory_holds_nothing_else() {
    let (_dir, memory, saved) = to_replace();
    let collection = memory.semantic().store.collection().expect("test");
    let stray = json!({ "content": "no vector" });
    collection.store_node_payload(9, &stray).expect("test");
    memory.semantic().deserialize(&saved).expect("test");
    is_the_saved_one(&memory);
    assert_eq!(collection.stored_ids(), [1, 2, 3]);
}

/// A disk that fails in the middle of a restore, wherever, leaves something
/// that the same restore finishes.
#[test]
fn a_restore_the_disk_stopped_is_finished_by_the_next() {
    let faults = [
        (PAYLOAD_LOG, 0),
        (VECTOR_LOG, 0),
        (PAYLOAD_LOG, 1),
        (VECTOR_LOG, 1),
        ("Edge WAL", 0),
    ];
    for (log, after) in faults {
        let (_dir, memory, saved) = to_replace();
        let fault = fail_fsync_after(log, after);
        let stopped = memory.semantic().deserialize(&saved);
        drop(fault);
        stopped.expect_err("test: stopped");
        memory.semantic().deserialize(&saved).expect("test");
        is_the_saved_one(&memory);
    }
}

/// An event is there once after its removal failed: as an event when its
/// vector could not go, as a fact when that went and its payload did not
/// follow. And once again after the next cycle, as a fact.
#[test]
fn an_event_whose_removal_failed_is_there_once() {
    for (log, is_event) in [(VECTOR_LOG, true), (PAYLOAD_LOG, false)] {
        let (_dir, _db, memory) = fresh();
        record(&memory, 1, "happened once");
        // The fact is stored first.
        let fault = fail_fsync_after(log, 1);
        let refused = memory.auto_expire();
        drop(fault);
        refused.expect_err("test: the disk failed");
        let (one, none) = (rows(&[(1, "happened once")]), Vec::new());
        let left = if is_event { (none, one) } else { (one, none) };
        assert_eq!((facts(&memory), events(&memory)), left, "{log}");

        let next = memory.auto_expire().expect("test: the next cycle");
        assert_eq!(next.episodic_consolidated, usize::from(is_event));
        assert_eq!(facts(&memory), rows(&[(1, "happened once")]), "{log}");
        assert_eq!(events(&memory), [], "{log}");
    }
}

/// A fact that cannot be stored leaves its event alone.
#[test]
fn a_fact_that_cannot_be_stored_leaves_the_event() {
    let (_dir, _db, memory) = fresh();
    record(&memory, 1, "happened once");
    let fault = fail_next_fsync(PAYLOAD_LOG);
    let refused = memory.auto_expire();
    drop(fault);
    refused.expect_err("test: the disk failed");
    assert_eq!(facts(&memory), []);
    assert_eq!(events(&memory), rows(&[(1, "happened once")]));
}

/// The fact made of an event that changed meanwhile is taken back, unless it
/// changed too: it is someone's now.
#[test]
fn a_fact_changed_since_it_was_made_is_not_taken_back() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, "met");
    let other = view(&db);
    let crossing = pause_after_row_write(move || {
        let write = move || {
            store(&other, 1, "edited");
            record(&other, 1, "met twice");
        };
        std::thread::spawn(write).join().expect("test: a write");
    });
    let cycle = memory.auto_expire().expect("test: a cycle");
    drop(crossing);
    assert_eq!(cycle.episodic_consolidated, 0);
    assert_eq!(facts(&memory), rows(&[(1, "edited")]));
    assert_eq!(events(&memory), rows(&[(1, "met twice")]));
}

/// The same text stored again is someone's fact, not the one made of the event.
#[test]
fn a_fact_stored_again_since_it_was_made_is_not_taken_back() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, "met");
    let other = view(&db);
    let crossing = pause_after_row_write(move || {
        let write = move || {
            let stored = other.semantic().store(1, "met", &[0.0, 1.0, 0.0, 0.0]);
            stored.expect("test: a fact");
            record(&other, 1, "met twice");
        };
        std::thread::spawn(write).join().expect("test: a write");
    });
    let cycle = memory.auto_expire().expect("test: a cycle");
    drop(crossing);
    assert_eq!(cycle.episodic_consolidated, 0);
    assert_eq!(facts(&memory), rows(&[(1, "met")]));
    assert_eq!(events(&memory), rows(&[(1, "met twice")]));
}

/// What it was told of, `+` for a write and `-` for a delete.
#[derive(Default)]
struct Told(parking_lot::Mutex<Vec<String>>);

impl DatabaseObserver for Told {
    fn on_upsert(&self, collection: &str, rows: usize) {
        self.0.lock().push(format!("+{rows} {collection}"));
    }

    fn on_delete(&self, collection: &str, rows: usize) {
        self.0.lock().push(format!("-{rows} {collection}"));
    }
}

/// The fact goes, and its payload does not follow. The observer heard of the
/// fact, never that it is gone.
#[test]
fn the_observer_hears_of_a_fact_half_taken_back() {
    let dir = TempDir::new().expect("test: tempdir");
    let told = Arc::new(Told::default());
    let observer = Arc::clone(&told) as Arc<dyn DatabaseObserver>;
    let db = Database::open_with_observer(dir.path(), observer).expect("test: database");
    let db = Arc::new(db);
    let memory = view(&db);
    record(&memory, 1, "met");
    let other = view(&db);
    let crossing = pause_after_row_write(move || {
        let write = move || record(&other, 1, "met twice");
        std::thread::spawn(write).join().expect("test: a write");
    });
    told.0.lock().clear();
    // The fact's payload, then its removal's.
    let fault = fail_fsync_after(PAYLOAD_LOG, 1);
    let refused = memory.auto_expire();
    drop((fault, crossing));
    refused.expect_err("test: the disk failed");
    assert_eq!(facts(&memory), []);
    let facts_told: Vec<String> = told.0.lock().drain(..).collect();
    let of_facts = facts_told.iter().filter(|it| it.contains("semantic"));
    let signs: String = of_facts.map(|it| &it[..1]).collect();
    assert_eq!(signs, "+-", "{facts_told:?}");
}

/// From before the fact is stored until the event is gone, the event is
/// moving, for every view of the database.
#[test]
fn an_event_is_moving_until_it_is_gone() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, "met");
    let asked = |db: &Arc<Database>| {
        let db = Arc::clone(db);
        move || assert!(db.event_moves.is_moving())
    };
    let before = pause_before_text_wal(asked(&db));
    let after = pause_after_delete_stores(asked(&db));
    assert!(!db.event_moves.is_moving());
    memory.auto_expire().expect("test: a cycle");
    drop((before, after));
    assert!(!db.event_moves.is_moving());
}

/// A snapshot read while an event moves held it twice, or not at all.
#[test]
fn a_snapshot_waits_for_the_event_that_moves() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, "met");
    let snapshots = TempDir::new().expect("test: tempdir");
    let path = snapshots.path().to_str().expect("test").to_owned();
    let other = view(&db).with_snapshots(&path, 5);
    let (done, taken) = channel();

    let moving = db.event_moves.moving().expect("test: no restore");
    let snapshot = std::thread::spawn(move || {
        other.snapshot().expect("test: a snapshot");
        done.send(()).expect("test: heard");
    });
    let early = taken.recv_timeout(Duration::from_millis(300));
    assert_eq!(early, Err(RecvTimeoutError::Timeout));
    drop(moving);
    taken.recv().expect("test: taken");
    snapshot.join().expect("test: the other view");
}

/// An event that became a fact while its memory is restored would be both.
#[test]
fn no_event_moves_while_the_memory_is_restored() {
    let (_dir, db, memory) = fresh();
    let snapshots = TempDir::new().expect("test: tempdir");
    let memory = memory.with_snapshots(snapshots.path().to_str().expect("test"), 5);
    record(&memory, 1, "met");
    memory.snapshot().expect("test: a snapshot");

    let other = view(&db);
    let crossing = pause_after_row_write(move || {
        let cycle = move || {
            let cycle = other.auto_expire().expect("test: a cycle");
            assert_eq!(cycle.episodic_consolidated, 0);
        };
        std::thread::spawn(cycle).join().expect("test: a cycle");
    });
    memory.load_latest_snapshot().expect("test: restored");
    drop(crossing);
    assert_eq!(facts(&memory), []);
    assert_eq!(events(&memory), rows(&[(1, "met")]));
    let after = memory.auto_expire().expect("test: a cycle");
    assert_eq!(after.episodic_consolidated, 1);
}
