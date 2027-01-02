//! A memory is changed from what was read of it, and another write lands in
//! between: both changes remain (`collection/core/row_changes.rs`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Map, Value};
use tempfile::TempDir;

use super::reinforcement::{ReinforcementContext, ReinforcementStrategy};
use super::{AgentMemory, EvictionConfig};
use crate::collection::write_hooks::{self, pause_before_text_wal};
use crate::collection::Collection;
use crate::hook_guard::Armed;
use crate::storage::presence::fault::payloads_read;
use crate::Database;

const FACT: &str = "_semantic_memory";
const EVENT: &str = "_episodic_memory";
const PROCEDURE: &str = "_procedural_memory";
const VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

/// A memory holding fact 1, event 1 and procedure 1, of confidence 0.4.
fn memory() -> (TempDir, Arc<Database>, AgentMemory) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Arc::new(Database::open(dir.path()).expect("test: database"));
    let memory = AgentMemory::with_dimension(Arc::clone(&db), 4).expect("test: memory");
    memory
        .semantic()
        .store(1, "first", &VECTOR)
        .expect("test: fact");
    memory
        .episodic()
        .record(1, "met", 10, Some(&VECTOR))
        .expect("test: event");
    memory
        .procedural()
        .learn(1, "steps", &["one".to_owned()], Some(&VECTOR), 0.4)
        .expect("test: procedure");
    (dir, db, memory)
}

fn get_collection(db: &Database, name: &str) -> crate::Result<Collection> {
    Ok(db.find_vector_collection(name)?.inner)
}

fn run(db: &Database, sql: &str) {
    let query = crate::velesql::Parser::parse(sql).expect("test: a statement");
    db.execute_query(&query, &std::collections::HashMap::new())
        .expect("test: run");
}

/// Runs `sql` on a thread of its own, to its end, once the next write of
/// this thread has read its row and before it takes a lock.
fn crossed_by(db: &Arc<Database>, sql: String) -> Armed {
    let db = Arc::clone(db);
    crossed_by_write(move || run(&db, &sql))
}

/// [`crossed_by`], for a write that is no statement.
fn crossed_by_write(write: impl FnOnce() + Send + 'static) -> Armed {
    pause_before_text_wal(move || {
        let other = std::thread::spawn(write);
        other.join().expect("test: the other write");
    })
}

fn fields(db: &Database, name: &str) -> Map<String, Value> {
    let collection = get_collection(db, name).expect("test: registered");
    let row = collection
        .get(&[1])
        .expect("test: read")
        .pop()
        .flatten()
        .expect("test: row 1");
    match row.payload {
        Some(Value::Object(fields)) => fields,
        other => panic!("{name}: {other:?}"),
    }
}

fn vector_work(db: &Database, name: &str) -> (u64, u64) {
    let collection = get_collection(db, name).expect("test: registered");
    write_hooks::vector_work(&collection)
}

#[test]
fn a_ttl_keeps_what_another_wrote_meanwhile() {
    let (_dir, db, memory) = memory();
    for name in [FACT, EVENT, PROCEDURE] {
        let before = vector_work(&db, name);
        let crossing = crossed_by(&db, format!("UPDATE {name} SET tag = 'x' WHERE id = 1"));
        let set = match name {
            FACT => memory.semantic().set_ttl(1, 3_600),
            EVENT => memory.episodic().set_ttl(1, 3_600),
            _ => memory.procedural().set_ttl(1, 3_600),
        };
        set.expect("test: ttl");
        drop(crossing);
        let fields = fields(&db, name);
        assert_eq!(fields.get("tag"), Some(&json!("x")), "{name}: {fields:?}");
        assert!(fields.contains_key("_veles_expires_at"), "{name}");
        assert_eq!(vector_work(&db, name), before, "{name}: no vector written");
    }
}

#[test]
fn a_ttl_reads_its_row_once() {
    let (_dir, _db, memory) = memory();
    let before = payloads_read();
    memory.semantic().set_ttl(1, 3_600).expect("test: ttl");
    assert_eq!(payloads_read() - before, 1);
}

#[test]
fn a_metadata_update_keeps_what_another_wrote_meanwhile() {
    let (_dir, db, memory) = memory();
    let before = vector_work(&db, FACT);
    let crossing = crossed_by(&db, format!("UPDATE {FACT} SET tag = 'x' WHERE id = 1"));
    let updates = Map::from_iter([("source".to_owned(), json!("book"))]);
    memory
        .semantic()
        .update_metadata(1, &updates)
        .expect("test: metadata");
    drop(crossing);
    let fields = Value::Object(fields(&db, FACT));
    let both = json!({ "content": "first", "tag": "x", "source": "book" });
    assert_eq!(fields, both);
    assert_eq!(vector_work(&db, FACT), before, "no vector written");
}

#[test]
fn a_fact_stored_again_keeps_what_was_learned_of_it_meanwhile() {
    let (_dir, db, memory) = memory();
    let learned = format!("UPDATE {FACT} SET _veles_confidence = 0.9 WHERE id = 1");
    let crossing = crossed_by(&db, learned);
    memory
        .semantic()
        .store(1, "second", &VECTOR)
        .expect("test: stored again");
    drop(crossing);
    let fields = Value::Object(fields(&db, FACT));
    let both = json!({ "content": "second", "_veles_confidence": 0.9 });
    assert_eq!(fields, both);
}

#[test]
fn a_reinforcement_keeps_what_another_wrote_meanwhile() {
    let (_dir, db, memory) = memory();
    let before = vector_work(&db, PROCEDURE);
    let crossing = crossed_by(
        &db,
        format!("UPDATE {PROCEDURE} SET usage_count = 7, success_count = 7 WHERE id = 1"),
    );
    memory.procedural().reinforce(1, true).expect("test");
    drop(crossing);
    let fields = fields(&db, PROCEDURE);
    let counts = (fields.get("usage_count"), fields.get("success_count"));
    assert_eq!(counts, (Some(&json!(8)), Some(&json!(8))));
    assert_eq!(vector_work(&db, PROCEDURE), before, "no vector written");
}

/// A reinforcement changes what it computes, and no other field.
#[test]
fn a_reinforcement_keeps_the_fields_it_does_not_compute() {
    let (_dir, db, memory) = memory();
    run(
        &db,
        &format!("UPDATE {PROCEDURE} SET owner = 'ops' WHERE id = 1"),
    );
    memory.procedural().reinforce(1, true).expect("test");
    assert_eq!(fields(&db, PROCEDURE).get("owner"), Some(&json!("ops")));
}

/// Counts its calls, and checks that nothing is locked around them.
#[derive(Default)]
struct Foreign(AtomicUsize);

impl ReinforcementStrategy for Foreign {
    fn update_confidence(&self, current: f32, _: bool, _: &ReinforcementContext) -> f32 {
        assert_eq!(crate::lock_audit::guards_held(), 0, "a lock is held");
        self.0.fetch_add(1, Ordering::Relaxed);
        current + 0.1
    }

    fn name(&self) -> &'static str {
        "foreign"
    }
}

/// A strategy is the caller's code: it runs with no lock held, and again on
/// the row as another write left it.
#[test]
fn a_strategy_runs_again_when_its_row_changed() {
    let (_dir, db, memory) = memory();
    let strategy = Foreign::default();
    let crossing = crossed_by(
        &db,
        format!("UPDATE {PROCEDURE} SET confidence = 0.5 WHERE id = 1"),
    );
    memory
        .procedural()
        .reinforce_with_strategy(1, true, &strategy)
        .expect("test");
    drop(crossing);
    assert_eq!(strategy.0.load(Ordering::Relaxed), 2);
    let confidence = fields(&db, PROCEDURE)["confidence"].as_f64();
    assert!((confidence.expect("test: a number") - 0.6).abs() < 1e-6);
}

#[test]
fn a_reinforcement_brings_back_no_procedure_deleted_meanwhile() {
    let (_dir, db, memory) = memory();
    let crossing = crossed_by(&db, format!("DELETE FROM {PROCEDURE} WHERE id = 1"));
    let refused = memory.procedural().reinforce(1, true);
    drop(crossing);
    assert!(
        matches!(refused, Err(super::AgentMemoryError::NotFound(_))),
        "{refused:?}"
    );
    let procedures = get_collection(&db, PROCEDURE).expect("test");
    assert_eq!(procedures.len(), 0);
}

#[test]
fn a_procedure_reinforced_meanwhile_is_not_evicted() {
    let (_dir, db, memory) = memory();
    let crossing = crossed_by(
        &db,
        format!("UPDATE {PROCEDURE} SET confidence = 0.9 WHERE id = 1"),
    );
    let evicted = memory.evict_low_confidence_procedures(0.5).expect("test");
    drop(crossing);
    assert_eq!(evicted, 0);
    assert_eq!(fields(&db, PROCEDURE)["confidence"], json!(0.9));
}

/// A row that is no procedure is listed by nothing: its low confidence evicts nothing
/// either.
#[test]
fn an_eviction_leaves_the_rows_that_are_no_procedure() {
    let (_dir, db, memory) = memory();
    let procedures = get_collection(&db, PROCEDURE).expect("test: collection");
    let others = [
        json!({ "confidence": 0.1 }),
        json!({ "confidence": 0.1, "name": "n" }),
        json!({ "confidence": 0.1, "steps": ["s"] }),
        json!({ "confidence": 0.1, "name": "n", "steps": "s" }),
        json!({ "confidence": 0.1, "name": 1, "steps": ["s"] }),
    ];
    let point = |(id, fields)| crate::Point::new(id, VECTOR.to_vec(), Some(fields));
    procedures
        .upsert((10..).zip(others).map(point))
        .expect("test: rows");
    drop(memory);
    let memory = AgentMemory::with_dimension(Arc::clone(&db), 4).expect("test: memory");

    run(
        &db,
        &format!("UPDATE {PROCEDURE} SET confidence = 0.1 WHERE id = 1"),
    );
    let evicted = memory.evict_low_confidence_procedures(0.5).expect("test");
    assert_eq!(evicted, 1, "the procedure");
    let left = procedures
        .get(&[1, 10, 11, 12, 13, 14])
        .expect("test: read");
    let left: Vec<bool> = left.iter().map(Option::is_some).collect();
    assert_eq!(left, [false, true, true, true, true, true]);
}

/// A payload with no fields has no confidence to change: it is refused, and kept.
#[test]
fn a_reinforcement_replaces_no_payload_without_fields() {
    let (_dir, db, memory) = memory();
    let procedures = get_collection(&db, PROCEDURE).expect("test: collection");
    let text = crate::Point::new(1, VECTOR.to_vec(), Some(json!("text")));
    procedures.upsert([text]).expect("test: text");
    let refused = memory.procedural().reinforce(1, true);
    assert!(refused.is_err(), "{refused:?}");
    let kept = procedures.get(&[1]).expect("test: read").pop().flatten();
    assert_eq!(kept.and_then(|row| row.payload), Some(json!("text")));
}

/// A fact that expired and is stored again while the sweep is under way is
/// another fact: the sweep leaves it.
#[test]
fn a_sweep_leaves_a_fact_stored_again_meanwhile() {
    let (_dir, db, memory) = memory();
    memory.semantic().set_ttl(1, 0).expect("test: expired");
    let other = AgentMemory::with_dimension(Arc::clone(&db), 4).expect("test: a second view");
    let crossing = crossed_by_write(move || {
        let stored = other.semantic().store(1, "back", &VECTOR);
        stored.expect("test: stored again");
    });
    let swept = memory.auto_expire().expect("test: a sweep");
    drop(crossing);
    assert_eq!(swept.semantic_expired, 0);
    let fact = memory.semantic().get(1).expect("test: a read");
    assert_eq!(fact.expect("test: the fact").0, "back");
}

/// Two facts that ask for one free id at once, through two views, get one
/// each.
#[test]
fn two_new_facts_never_share_an_id() {
    let (_dir, db, memory) = memory();
    let other = AgentMemory::with_dimension(Arc::clone(&db), 4).expect("test: a second view");
    let crossing = crossed_by_write(move || {
        let stored = other.semantic().store_unique(7, "theirs", &VECTOR);
        assert_eq!(stored.expect("test: the other"), 7);
    });
    let ours = memory.semantic().store_unique(7, "ours", &VECTOR);
    drop(crossing);
    assert_eq!(ours.expect("test: ours"), 8);
    let facts = memory.semantic().list_all().expect("test: a list");
    let stored = [(1, "first"), (7, "theirs"), (8, "ours")];
    assert_eq!(facts, stored.map(|(id, fact)| (id, fact.to_owned())));
}

/// A memory that makes facts of the events older than a second, whose one
/// event, of time 10, is.
fn consolidating() -> (TempDir, Arc<Database>, AgentMemory) {
    let (dir, db, memory) = memory();
    let config = EvictionConfig {
        consolidation_age_threshold: 1,
        ..EvictionConfig::default()
    };
    (dir, db, memory.with_eviction_config(config))
}

/// An event another write changed while it became a fact keeps its change,
/// and is a fact at the next cycle, once.
#[test]
fn an_event_changed_while_it_is_consolidated_stays_an_event() {
    let (_dir, db, memory) = consolidating();
    let changed = format!("UPDATE {EVENT} SET description = 'met twice' WHERE id = 1");
    let crossing = crossed_by(&db, changed);
    let first = memory.auto_expire().expect("test: a cycle");
    drop(crossing);
    assert_eq!(first.episodic_consolidated, 0);
    assert_eq!(fields(&db, EVENT)["description"], json!("met twice"));
    assert_eq!(memory.semantic().count().expect("test: count"), 1);

    let second = memory.auto_expire().expect("test: a cycle");
    assert_eq!(second.episodic_consolidated, 1);
    let facts = memory.semantic().list_all().expect("test: a list");
    let stored = [(1, "first"), (2, "met twice")];
    assert_eq!(facts, stored.map(|(id, fact)| (id, fact.to_owned())));
    let events = memory.episodic().recent(10, None).expect("test: events");
    assert!(events.is_empty(), "{events:?}");
}

/// A fact made of an event that expires expires when the event would have.
#[test]
fn a_consolidated_event_keeps_its_expiry() {
    let (_dir, db, memory) = consolidating();
    memory.episodic().set_ttl(1, 3_600).expect("test: ttl");
    let expiry = fields(&db, EVENT)["_veles_expires_at"].clone();
    memory.auto_expire().expect("test: a cycle");
    let fact = memory.semantic().get_metadata(2).expect("test: a read");
    let fact = fact.expect("test: the fact");
    assert_eq!(fact.get("_veles_expires_at"), Some(&expiry));
}
