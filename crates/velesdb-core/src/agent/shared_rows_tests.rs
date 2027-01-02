//! A memory is what the rows of its collections say: another view of the same
//! database, a statement over a collection and a restart change nothing of
//! what is read.

use std::sync::Arc;

use serde_json::{json, Map};
use tempfile::TempDir;

use super::snapshot::{save_snapshot_to_file, MemoryState};
use super::{AgentMemory, AgentMemoryError};
use crate::storage::presence::fault::payloads_read;
use crate::{Database, Point};

const VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
const EVENTS: &str = "_episodic_memory";
const FACTS: &str = "_semantic_memory";

fn view(db: &Arc<Database>) -> AgentMemory {
    AgentMemory::with_dimension(Arc::clone(db), 4).expect("test: memory")
}

fn open(dir: &TempDir) -> (Arc<Database>, AgentMemory) {
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    let memory = view(&db);
    (db, memory)
}

fn fresh() -> (TempDir, Arc<Database>, AgentMemory) {
    let dir = TempDir::new().expect("test: tempdir");
    let (db, memory) = open(&dir);
    (dir, db, memory)
}

fn record(memory: &AgentMemory, id: u64, timestamp: i64) {
    let event = format!("event {id}");
    let recorded = memory
        .episodic()
        .record(id, &event, timestamp, Some(&VECTOR));
    recorded.expect("test: an event");
}

fn recent(memory: &AgentMemory, limit: usize, since: Option<i64>) -> Vec<u64> {
    let events = memory
        .episodic()
        .recent(limit, since)
        .expect("test: recent");
    events.iter().map(|event| event.0).collect()
}

fn older(memory: &AgentMemory, than: i64, limit: usize) -> Vec<u64> {
    let events = memory.episodic().older_than(than, limit);
    let events = events.expect("test: older_than");
    events.iter().map(|event| event.0).collect()
}

fn run(db: &Database, sql: &str) {
    let query = crate::velesql::Parser::parse(sql).expect("test: a statement");
    db.execute_query(&query, &std::collections::HashMap::new())
        .expect("test: run");
}

#[test]
fn a_memory_sees_what_another_view_wrote() {
    let (_dir, db, ours) = fresh();
    let theirs = view(&db);
    theirs.semantic().store(1, "a fact", &VECTOR).expect("test");
    record(&theirs, 2, 10);
    let learned = theirs
        .procedural()
        .learn(3, "a skill", &["go".to_owned()], None, 0.1);
    learned.expect("test: a procedure");

    let facts = ours.semantic();
    assert_eq!(facts.count().expect("test"), 1);
    assert_eq!(facts.list_all().expect("test"), [(1, "a fact".to_owned())]);
    let tag = Map::from_iter([("tag".to_owned(), json!("x"))]);
    facts.update_metadata(1, &tag).expect("test: an update");
    assert_eq!(recent(&ours, 5, None), [2]);
    assert_eq!(older(&ours, 11, 5), [2]);
    assert_eq!(ours.procedural().list_all().expect("test").len(), 1);
    let evicted = ours.evict_low_confidence_procedures(0.5);
    assert_eq!(evicted.expect("test: an eviction"), 1);

    facts.clear().expect("test: clear");
    assert!(theirs.semantic().is_empty().expect("test"));
}

#[test]
fn a_memory_sees_what_a_statement_wrote() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, 10);
    record(&memory, 2, 20);
    run(
        &db,
        &format!("UPDATE {EVENTS} SET timestamp = 30 WHERE id = 1"),
    );
    assert_eq!(recent(&memory, 1, None), [1]);
    run(&db, &format!("DELETE FROM {EVENTS} WHERE id = 1"));
    assert_eq!(recent(&memory, 5, None), [2]);
}

#[test]
fn an_expiry_one_view_sets_holds_for_the_others_and_is_swept_by_any() {
    let (_dir, db, ours) = fresh();
    let theirs = view(&db);
    for id in [1, 2] {
        ours.semantic().store(id, "a fact", &VECTOR).expect("test");
    }
    ours.semantic()
        .relate(1, 2, "KNOWS", None)
        .expect("test: a relation");
    theirs.set_semantic_ttl(2, 0).expect("test: an expiry");

    assert_eq!(ours.semantic().count().expect("test"), 1);
    assert_eq!(ours.semantic().relations(1).expect("test"), []);
    let bounded = ours.semantic().relations_bounded(1, 5).expect("test");
    assert!(bounded.edges.is_empty() && !bounded.truncated);
    let again = ours.set_semantic_ttl(2, 60);
    assert!(matches!(again, Err(AgentMemoryError::NotFound(_))));
    assert_eq!(ours.auto_expire().expect("test").semantic_expired, 1);
    assert_eq!(theirs.auto_expire().expect("test").semantic_expired, 0);
    let stored = ours.semantic().store.collection().expect("test");
    assert_eq!(stored.stored_ids(), [1]);
}

/// The durable expiry and the one a facade used to keep in memory are one.
#[test]
fn an_expiry_outlives_a_restart() {
    let (dir, db, memory) = fresh();
    for id in [1, 2] {
        memory
            .semantic()
            .store(id, "a fact", &VECTOR)
            .expect("test");
        record(&memory, id, 10);
    }
    memory.set_semantic_ttl(1, 0).expect("test");
    memory.set_episodic_ttl(2, 0).expect("test");
    drop((memory, db));

    let (_db, memory) = open(&dir);
    assert_eq!(memory.semantic().count().expect("test"), 1);
    assert_eq!(recent(&memory, 5, None), [1]);
    let swept = memory.auto_expire().expect("test");
    assert_eq!((swept.semantic_expired, swept.episodic_expired), (1, 1));
}

/// A statement may write an expiry as a float: every read took it for none.
#[test]
fn an_expiry_that_is_a_float_expires() {
    let (_dir, db, memory) = fresh();
    memory.semantic().store(1, "a fact", &VECTOR).expect("test");
    let set = format!("UPDATE {FACTS} SET _veles_expires_at = 1000.5 WHERE id = 1");
    run(&db, &set);
    assert_eq!(memory.semantic().count().expect("test"), 0);
    assert_eq!(memory.semantic().get(1).expect("test"), None);
    assert_eq!(memory.auto_expire().expect("test").semantic_expired, 1);
}

#[test]
fn events_of_one_time_are_ordered_by_id() {
    let (_dir, _db, memory) = fresh();
    for (id, timestamp) in [(1, 10), (2, 20), (3, 20), (4, 20), (5, 30)] {
        record(&memory, id, timestamp);
    }
    assert_eq!(recent(&memory, 3, None), [5, 4, 3]);
    assert_eq!(recent(&memory, 9, Some(20)), [5]);
    assert_eq!(older(&memory, 30, 3), [1, 2, 3]);
    assert_eq!(older(&memory, 20, 9), [1]);
    assert!(recent(&memory, 0, None).is_empty());
}

/// Times in nanoseconds are past 2^53, where a float stands for several: the
/// index holds them as floats, and the events are told apart all the same.
#[test]
fn times_a_float_cannot_tell_apart_are_told_apart() {
    const NOW: i64 = 1_800_000_000_000_000_001;
    let (_dir, _db, memory) = fresh();
    // Ids against the order of the times.
    for (id, timestamp) in [(1, NOW + 3), (2, NOW + 2), (3, NOW + 1), (4, NOW)] {
        record(&memory, id, timestamp);
    }
    record(&memory, 5, i64::MIN);
    record(&memory, 6, i64::MAX);
    assert_eq!(recent(&memory, 3, None), [6, 1, 2]);
    assert_eq!(recent(&memory, 9, Some(NOW + 1)), [6, 1, 2]);
    assert_eq!(older(&memory, NOW + 2, 9), [5, 4, 3]);
    assert_eq!(older(&memory, NOW + 2, 2), [5, 4]);
}

/// The last events are read, not the history: the cost is the `limit`.
#[test]
fn recent_reads_as_many_rows_as_it_returns() {
    let (_dir, _db, memory) = fresh();
    for id in 0..500 {
        record(&memory, id, i64::try_from(id).expect("test"));
    }
    let before = payloads_read();
    assert_eq!(recent(&memory, 10, None).len(), 10);
    assert_eq!(payloads_read() - before, 10);
    assert_eq!(older(&memory, 400, 10).len(), 10);
    assert_eq!(payloads_read() - before, 20);
}

/// Expired events nobody swept come first: the ones behind them are found.
#[test]
fn recent_reads_past_the_expired_events() {
    let (_dir, _db, memory) = fresh();
    for id in 0..60 {
        record(&memory, id, i64::try_from(id).expect("test"));
    }
    for id in 10..60 {
        memory.set_episodic_ttl(id, 0).expect("test");
    }
    assert_eq!(recent(&memory, 3, None), [9, 8, 7]);
}

#[test]
fn recent_survives_the_drop_of_its_index() {
    let (_dir, db, memory) = fresh();
    record(&memory, 1, 10);
    let events = db.find_vector_collection(EVENTS).expect("test").inner;
    assert!(events.drop_secondary_index("timestamp"));
    assert_eq!(recent(&memory, 5, None), [1]);
}

/// The files under `dir`, each with its bytes.
fn files(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("test: a directory") {
        let path = entry.expect("test: an entry").path();
        if path.is_dir() {
            files.extend(self::files(&path));
        } else {
            let bytes = std::fs::read(&path).expect("test: a file");
            files.push((path, bytes));
        }
    }
    files.sort();
    files
}

#[test]
fn reading_a_memory_writes_nothing() {
    let (dir, db, memory) = fresh();
    record(&memory, 1, 10);
    drop((memory, db));
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    for name in db.list_collections() {
        db.find_vector_collection(&name).expect("test: opened");
    }
    let before = files(dir.path());
    let memory = AgentMemory::open_existing(Arc::clone(&db), 4).expect("test");
    let memory = memory.expect("test: the memory exists");
    assert_eq!(recent(&memory, 5, None), [1]);
    assert!(files(dir.path()) == before, "a read changed a file");
}

/// A snapshot of an older version has the expiries apart, in a section of its
/// own: they are given to the rows.
#[test]
fn the_expiries_of_an_older_snapshot_are_restored() {
    let (_dir, _db, memory) = fresh();
    for id in [1, 2] {
        memory
            .semantic()
            .store(id, "a fact", &VECTOR)
            .expect("test");
        record(&memory, id, 10);
    }
    let mut ttl = 2_u64.to_le_bytes().to_vec();
    // Fact 1 and event 2 expired at second 1000.
    for (store, id) in [(0_u8, 1_u64), (1, 2)] {
        ttl.push(store);
        for number in [id, 1_000, 1] {
            ttl.extend(number.to_le_bytes());
        }
    }
    let state = |ttl| MemoryState {
        semantic: memory.semantic().serialize().expect("test"),
        episodic: memory.episodic().serialize().expect("test"),
        procedural: memory.procedural().serialize().expect("test"),
        ttl,
    };
    let snapshots = TempDir::new().expect("test: tempdir");
    let save = |version: u64, state: &MemoryState| {
        let path = snapshots.path().join(format!("snapshot_{version:08}.vamm"));
        save_snapshot_to_file(path, state).expect("test: a snapshot");
    };
    save(1, &state(ttl));
    save(2, &state(vec![9]));

    let (_dir, _db, other) = fresh();
    let other = other.with_snapshots(snapshots.path().to_str().expect("test"), 5);
    other.semantic().store(5, "kept", &VECTOR).expect("test");
    other
        .load_snapshot_version(2)
        .expect_err("test: a section that is none");
    let kept = other.semantic().list_all().expect("test");
    assert_eq!(kept, [(5, "kept".to_owned())], "nothing was written");

    other.load_snapshot_version(1).expect("test: restored");
    let facts = other.semantic().list_all().expect("test");
    assert_eq!(facts, [(2, "a fact".to_owned())]);
    assert_eq!(recent(&other, 5, None), [1]);
    let swept = other.auto_expire().expect("test");
    assert_eq!((swept.semantic_expired, swept.episodic_expired), (1, 1));
}

/// A restore the collection refuses leaves the memory as it was.
#[test]
fn a_refused_restore_changes_nothing() {
    let (_dir, _db, memory) = fresh();
    memory.semantic().store(1, "a fact", &VECTOR).expect("test");
    let short = Point::new(2, vec![1.0], Some(json!({ "content": "short" })));
    let refused = serde_json::to_vec(&json!({ "points": [short], "edges": [] }));
    let refused = memory.semantic().deserialize(&refused.expect("test"));
    refused.expect_err("test: a vector of another dimension");
    let facts = memory.semantic().list_all().expect("test");
    assert_eq!(facts, [(1, "a fact".to_owned())]);
}

/// Every id past the last one is taken: a gap is free.
#[test]
fn a_new_fact_finds_an_id_when_the_last_one_is_taken() {
    let (_dir, _db, memory) = fresh();
    let facts = memory.semantic();
    for id in [0, 1, 3, u64::MAX] {
        facts.store(id, "a fact", &VECTOR).expect("test");
    }
    let ids = [(); 2].map(|()| facts.store_unique(1, "new", &VECTOR).expect("test"));
    assert_eq!(ids, [2, 4]);
}
