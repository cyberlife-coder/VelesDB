//! Read-path control-plane gate — adversarial coverage of reads the gate
//! misses today.
//!
//! Three holes, each pinned by a test that fails until the read consults the
//! gate:
//!
//! * `SemanticMemory::edge_count` resolves its collection and reads its edge
//!   count without ever calling `authorize_memory_read` — the gate block that
//!   was written for it (operation `GraphTraversal`, context string
//!   `"semantic memory edge_count"`) sits inside `clear()` instead.
//! * `EpisodicMemory::get_with_embedding` resolves the collection and calls
//!   `collection.get(&[id]).expect("test: read")` directly, while every sibling read (`recent`,
//!   `older_than`, `serialize`, `recall_similar`) is gated.
//! * `Database::authorize_read` hands an observer scope filter to
//!   `scope_to_core_filter`, whose `velesql::Condition -> filter::Condition`
//!   lowering turns a `VectorSearch`/`Similarity`/`GraphMatch` conjunct into
//!   `Condition::And { conditions: vec![] }` — a tautology that matches every
//!   payload. A scope the leaf cannot express silently degrades to
//!   "match all" instead of refusing (`VELES-009`), so the caller that
//!   AND-composes it runs unscoped.
//!
//! And what every sized memory read owes the gate: it is asked first, before
//! the result ceiling and the dimension, and once.

#![cfg(feature = "persistence")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tempfile::TempDir;
use velesdb_core::agent::{AgentMemory, AgentMemoryError, EpisodicMemory, SemanticMemory};
use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, Error, QueryAccessContext,
};

/// Observer that denies every read it is asked about.
struct DenyAll;

impl DatabaseObserver for DenyAll {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let _ = ctx;
        Ok(AccessDecision::Deny(Error::Query(
            "read denied by test policy".to_string(),
        )))
    }
}

/// Observer returning a scope whose single conjunct is a `similarity()`
/// predicate — a `VelesQL` condition the `filter::Condition` language cannot
/// express.
struct SimilarityScope;

impl DatabaseObserver for SimilarityScope {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let _ = ctx;
        let filter =
            Parser::parse("SELECT * FROM c WHERE similarity(vector, [1.0, 0.0, 0.0, 0.0]) > 0.5")
                .expect("test: scope predicate parses")
                .select
                .where_clause;
        #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
        let mut scope = AccessScope::default();
        scope.filter = filter;
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

/// GIVEN a database whose observer denies every read
/// WHEN `SemanticMemory::edge_count` runs
/// THEN it fails with the denial — it reads the collection's edge store.
#[test]
fn semantic_memory_edge_count_is_gated() {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), Arc::new(DenyAll)).expect("test: open db");
    let semantic = SemanticMemory::new_from_db(Arc::new(db), 4).expect("test: memory");

    let result = semantic.edge_count();
    assert!(
        result.is_err(),
        "edge_count reads the collection and must fail under a denied read, \
         got {result:?}"
    );
}

/// GIVEN a database whose observer denies every read
/// WHEN `EpisodicMemory::get_with_embedding` runs
/// THEN it fails with the denial — it is a point payload lookup.
#[test]
fn episodic_memory_get_with_embedding_is_gated() {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), Arc::new(DenyAll)).expect("test: open db");
    let episodic = EpisodicMemory::new_from_db(Arc::new(db), 4).expect("test: memory");
    episodic
        .record(1, "an event", 1_700_000_000, Some(&[1.0, 0.0, 0.0, 0.0]))
        .expect("test: record is a write, not a gated read");

    let result = episodic.get_with_embedding(1);
    assert!(
        result.is_err(),
        "get_with_embedding reads a point payload and must fail under a denied \
         read, got {result:?}"
    );
}

/// GIVEN an observer that scopes every read by a `similarity()` conjunct —
/// which the `filter::Condition` language cannot express
/// WHEN the raw read gate resolves it
/// THEN it refuses rather than hand back a filter that matches every payload.
///
/// Today `scope_to_core_filter` lowers the conjunct to an empty `And` — a
/// tautology — so `authorize_read` returns `Ok(Some(f))` with
/// `f.matches(anything) == true`: callers that AND-compose it run unscoped
/// and callers that "fail closed on `Some`" refuse a scope that was never
/// really applied. Either way the observer's scope is silently dropped.
#[test]
fn raw_gate_refuses_a_scope_it_cannot_express() {
    let dir = TempDir::new().expect("test: tempdir");
    let db =
        Database::open_with_observer(dir.path(), Arc::new(SimilarityScope)).expect("test: open db");

    let outcome = db.authorize_read(
        "c",
        velesdb_core::observer::QueryOperationKind::VectorSearch,
        None,
        None,
    );

    match outcome {
        Err(_) => {} // fail closed, as VELES-009 requires
        Ok(None) => panic!("an inexpressible scope must not read as an unscoped allow"),
        Ok(Some(filter)) => {
            assert!(
                !filter.matches_point(1, Some(&serde_json::json!({"tenant": "someone-else"}))),
                "a scope the leaf cannot express was lowered to a match-all \
                 tautology instead of being refused"
            );
        }
    }
}

/// Observer that counts the reads it is asked about and answers each alike.
struct Counting {
    deny: bool,
    asked: AtomicUsize,
}

impl DatabaseObserver for Counting {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let _ = ctx;
        self.asked.fetch_add(1, Ordering::Relaxed);
        Ok(if self.deny {
            AccessDecision::Deny(Error::AccessDenied("no memory read".to_string()))
        } else {
            AccessDecision::Allow
        })
    }
}

/// A memory whose reads `observer` decides, and that observer.
fn counted_memory(dir: &TempDir, deny: bool) -> (AgentMemory, Arc<Counting>) {
    let observer = Arc::new(Counting {
        deny,
        asked: AtomicUsize::new(0),
    });
    let db = Database::open_with_observer(dir.path(), Arc::clone(&observer) as Arc<_>)
        .expect("test: open db");
    let memory = AgentMemory::new(Arc::new(db)).expect("test: memory");
    observer.asked.store(0, Ordering::Relaxed);
    (memory, observer)
}

/// Every memory read that takes the number of rows the caller wants, run for
/// `k` rows nearest `query`: its name and its outcome.
fn sized_reads(
    memory: &AgentMemory,
    observer: &Counting,
    query: &[f32],
    k: usize,
) -> Vec<(&'static str, Result<(), AgentMemoryError>, usize)> {
    let (sem, epi, pro) = (memory.semantic(), memory.episodic(), memory.procedural());
    let none = serde_json::Map::new();
    let mut some = serde_json::Map::new();
    some.insert("content".into(), serde_json::json!("x"));
    let run = |name, read: &dyn Fn() -> Result<(), AgentMemoryError>| {
        let before = observer.asked.load(Ordering::Relaxed);
        let outcome = read();
        let asked = observer.asked.load(Ordering::Relaxed) - before;
        (name, outcome, asked)
    };
    vec![
        run("semantic.query", &|| sem.query(query, k).map(drop)),
        run("semantic.query_filtered", &|| {
            sem.query_filtered(query, k, &none, 0).map(drop)
        }),
        run("semantic.query_excluding", &|| {
            sem.query_excluding(query, k, &some).map(drop)
        }),
        run("semantic.query_excluding nothing", &|| {
            sem.query_excluding(query, k, &none).map(drop)
        }),
        run("episodic.recall_similar", &|| {
            epi.recall_similar(query, k).map(drop)
        }),
        run("episodic.recent", &|| epi.recent(k, None).map(drop)),
        run("episodic.older_than", &|| {
            epi.older_than(i64::MAX, k).map(drop)
        }),
        run("procedural.recall", &|| pro.recall(query, k, 0.0).map(drop)),
    ]
}

/// GIVEN a database whose observer denies every read
/// WHEN a memory read is also malformed: more rows than `search.max_results`,
/// or a query vector of another dimension
/// THEN it fails with the denial. The permission is asked first, so a caller
/// who may not read learns nothing of the database's configuration.
#[test]
fn a_denied_memory_read_is_a_denial_whatever_it_asks_for() {
    let dir = TempDir::new().expect("test: tempdir");
    let (memory, observer) = counted_memory(&dir, true);
    let dimension = memory.semantic().dimension();
    let above = velesdb_core::VelesConfig::default().search.max_results + 1;
    for (query, k) in [(vec![1.0; dimension], above), (vec![1.0; dimension + 1], 3)] {
        for (name, outcome, asked) in sized_reads(&memory, &observer, &query, k) {
            assert!(
                matches!(
                    outcome,
                    Err(AgentMemoryError::DatabaseError(Error::AccessDenied(_)))
                ),
                "{name}, k = {k}: {outcome:?}"
            );
            assert_eq!(asked, 1, "{name}, k = {k}");
        }
    }
}

/// GIVEN an observer that allows every read
/// WHEN a memory read runs
/// THEN the observer is asked about it once, not once per helper it runs
/// through: an audit trail holds one line per read.
#[test]
fn a_memory_read_asks_the_gate_once() {
    let dir = TempDir::new().expect("test: tempdir");
    let (memory, observer) = counted_memory(&dir, false);
    let query = vec![1.0; memory.semantic().dimension()];
    for k in [0, 3] {
        for (name, outcome, asked) in sized_reads(&memory, &observer, &query, k) {
            assert!(outcome.is_ok(), "{name}, k = {k}: {outcome:?}");
            assert_eq!(asked, 1, "{name}, k = {k}");
        }
    }
}

/// GIVEN a database whose observer denies every read
/// WHEN the procedures of low confidence are evicted
/// THEN it is refused, and none is removed: what is evicted is what a read of
/// their confidence says.
#[test]
fn a_denied_eviction_removes_nothing() {
    let dir = TempDir::new().expect("test: tempdir");
    let (memory, observer) = counted_memory(&dir, true);
    let steps = ["one".to_string()];
    let learned = memory.procedural().learn(1, "weak", &steps, None, 0.1);
    learned.expect("test: a procedure");
    let before = observer.asked.load(Ordering::Relaxed);
    let evicted = memory.evict_low_confidence_procedures(0.5);
    assert!(
        matches!(
            evicted,
            Err(AgentMemoryError::DatabaseError(Error::AccessDenied(_)))
        ),
        "{evicted:?}"
    );
    assert_eq!(observer.asked.load(Ordering::Relaxed) - before, 1);
    drop((memory, observer));

    let (memory, _observer) = counted_memory(&dir, false);
    let evicted = memory.evict_low_confidence_procedures(0.5);
    assert_eq!(evicted.expect("test: allowed"), 1);
}
