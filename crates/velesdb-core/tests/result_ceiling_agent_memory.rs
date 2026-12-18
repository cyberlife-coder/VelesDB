#![cfg(feature = "persistence")]

//! `AgentMemory` on a `Database` admits the caller's row count at its API
//! with the rule every typed search uses: a `k` (or `limit`) above
//! `search.max_results` is refused, never cut. What the memory fetches
//! internally to survive TTL eviction and filter misses — and what its own
//! maintenance reads — stays internal and is never checked.

use std::sync::Arc;

use serde_json::Map;
use velesdb_core::agent::{AgentMemory, AgentMemoryError};
use velesdb_core::{Database, Error, GuardRailKind, VelesConfig};

const CEILING: usize = 2;
const ROWS: u64 = 6;

/// A metadata filter, as the semantic reads take it.
type Filter = Map<String, serde_json::Value>;

fn memory(dir: &tempfile::TempDir) -> AgentMemory {
    let mut config = VelesConfig::default();
    config.search.max_results = CEILING;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    let memory = AgentMemory::new(Arc::new(db)).expect("test: memory");
    for id in 0..ROWS {
        let v = embedding(&memory, id);
        let steps = ["step".to_string()];
        memory
            .semantic()
            .store(id, &format!("fact {id}"), &v)
            .expect("test: store");
        let ts = i64::try_from(id).expect("test: ts");
        memory
            .episodic()
            .record(id, "event", ts, Some(&v))
            .expect("test: record");
        memory
            .procedural()
            .learn(id, "proc", &steps, Some(&v), 0.9)
            .expect("test: learn");
    }
    memory
}

fn embedding(memory: &AgentMemory, seed: u64) -> Vec<f32> {
    let dim = u64::try_from(memory.semantic().dimension()).expect("test: dim");
    let cell = |i: u64| u8::try_from((seed * 7 + i) % 13).expect("test: cell");
    (0..dim).map(|i| f32::from(cell(i)) + 1.0).collect()
}

fn assert_refused<T: std::fmt::Debug>(surface: &str, result: Result<T, AgentMemoryError>) {
    match result {
        Err(AgentMemoryError::DatabaseError(Error::GuardRail { kind, message })) => {
            assert_eq!(kind, GuardRailKind::Capacity, "{surface}");
            assert!(
                message.contains("search.max_results"),
                "{surface}: {message}"
            );
        }
        other => panic!("{surface}: expected a Capacity refusal, got {other:?}"),
    }
}

/// The query vector and the two filters the reads below share.
fn reads(memory: &AgentMemory) -> (Vec<f32>, Filter, Filter) {
    let mut exclude = Map::new();
    exclude.insert("content".into(), serde_json::json!("fact 0"));
    (embedding(memory, 99), Map::new(), exclude)
}

/// Every read that hands the caller up to `k` rows refuses a `k` above the
/// ceiling.
#[test]
fn every_memory_read_refuses_a_k_above_the_ceiling() {
    let dir = tempfile::TempDir::new().expect("test: dir");
    let memory = memory(&dir);
    let (q, none, exclude) = reads(&memory);
    let (sem, epi, pro) = (memory.semantic(), memory.episodic(), memory.procedural());
    let ask = CEILING + 4;
    assert_refused("semantic.query", sem.query(&q, ask));
    assert_refused(
        "semantic.query_filtered",
        sem.query_filtered(&q, ask, &none, 0),
    );
    assert_refused(
        "semantic.query_excluding",
        sem.query_excluding(&q, ask, &exclude),
    );
    assert_refused("episodic.recall_similar", epi.recall_similar(&q, ask));
    assert_refused("episodic.recent", epi.recent(ask, None));
    assert_refused("episodic.older_than", epi.older_than(i64::MAX, ask));
    assert_refused("procedural.recall", pro.recall(&q, ask, 0.0));
}

/// Every such read serves a `k` within the ceiling in full.
#[test]
fn every_memory_read_serves_a_k_within_the_ceiling() {
    let dir = tempfile::TempDir::new().expect("test: dir");
    let memory = memory(&dir);
    let (q, none, exclude) = reads(&memory);
    let (sem, epi, pro) = (memory.semantic(), memory.episodic(), memory.procedural());
    assert_eq!(sem.query(&q, CEILING).expect("test: query").len(), CEILING);
    let filtered = sem
        .query_filtered(&q, CEILING, &none, 3)
        .expect("test: filtered");
    assert_eq!(
        filtered.len(),
        CEILING,
        "an offset is depth, not rows received"
    );
    let kept = sem
        .query_excluding(&q, CEILING, &exclude)
        .expect("test: excluding");
    assert_eq!(kept.len(), CEILING);
    assert_eq!(
        epi.recall_similar(&q, CEILING).expect("test: recall").len(),
        CEILING
    );
    assert_eq!(
        epi.recent(CEILING, None).expect("test: recent").len(),
        CEILING
    );
    assert_eq!(
        epi.older_than(i64::MAX, CEILING)
            .expect("test: older")
            .len(),
        CEILING
    );
    assert_eq!(
        pro.recall(&q, CEILING, 0.0).expect("test: recall").len(),
        CEILING
    );
}

/// The memory's own maintenance reads past the ceiling: consolidation asks
/// for `max_entries_per_cycle + 1` old events, far above a ceiling of 2, and
/// moves every one of them.
#[test]
fn maintenance_reads_stay_internal() {
    let dir = tempfile::TempDir::new().expect("test: dir");
    let memory = memory(&dir);
    let outcome = memory.auto_expire().expect("test: auto_expire");
    assert_eq!(
        outcome.episodic_consolidated,
        usize::try_from(ROWS).expect("test: rows")
    );
    assert!(memory
        .episodic()
        .recent(CEILING, None)
        .expect("test: recent")
        .is_empty());
}
