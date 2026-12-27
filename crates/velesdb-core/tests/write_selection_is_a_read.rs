//! The rows a `VelesQL` write selects are a read of its target.
//!
//! `UPDATE` and `DELETE` find their rows with a `WHERE`, or take every row:
//! the read gate (`DatabaseObserver::on_query_request`) decides that read
//! before anything is written (`VELESQL_SPEC`, DML results). Under an
//! observer that allows every write:
//!
//! - a denial refuses the statement with the observer's error, the same one
//!   whether or not a row matches;
//! - a scope joins the `WHERE`: a row outside it is neither written nor
//!   counted, exactly as if it were not there;
//! - `DELETE EDGE` reads the edges, which no scope can narrow: refused under
//!   one as `SELECT EDGES` is;
//! - `TRUNCATE` selects nothing and runs; its counts are a read, withheld
//!   unless the target is readable unscoped;
//! - each collection is decided once per statement.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use velesdb_core::agent::AgentMemory;
use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, DistanceMetric, Error, GraphEdge,
    GraphSchema, Point, QueryAccessContext, SearchResult,
};

#[derive(Clone, Copy)]
enum Policy {
    Allow,
    Deny,
    /// The rows this WHERE keeps.
    Scope(&'static str),
    /// A scope with no filter: a tenant to forward, every row to read.
    Tenant,
}

/// Answers every read by the policy it holds, counting the questions; allows
/// every write.
struct Reads {
    policy: Mutex<Policy>,
    asked: Mutex<Vec<String>>,
}

impl DatabaseObserver for Reads {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        self.asked
            .lock()
            .expect("test: asked")
            .push(ctx.collection.to_string());
        let policy = *self.policy.lock().expect("test: policy");
        Ok(match policy {
            Policy::Allow => AccessDecision::Allow,
            Policy::Deny => AccessDecision::Deny(Error::AccessDenied("reads denied".into())),
            Policy::Tenant => AccessDecision::AllowWithScope(AccessScope::default()),
            Policy::Scope(keep) => {
                #[allow(clippy::field_reassign_with_default)] // `AccessScope` is non_exhaustive
                let mut scope = AccessScope::default();
                scope.filter = Parser::parse(&format!("SELECT * FROM c WHERE {keep}"))
                    .expect("test: scope")
                    .select
                    .where_clause;
                AccessDecision::AllowWithScope(scope)
            }
        })
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: Arc<Database>,
    reads: Arc<Reads>,
}

/// `docs`: points 1..=6, `x = id`, `y = 0`, tenant `a` for the odd ids and
/// `b` for the even ones, edge 100 from 1 to 2. `kg`: a graph, nodes 1 and 2.
fn fixture(policy: Policy) -> Fixture {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let reads = Arc::new(Reads {
        policy: Mutex::new(Policy::Allow),
        asked: Mutex::new(Vec::new()),
    });
    let db = Database::open_with_observer(dir.path(), reads.clone()).expect("test: open");
    db.create_vector_collection("docs", 4, DistanceMetric::Cosine)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.upsert((1..=6_u64).map(|id| {
        let tenant = if id % 2 == 1 { "a" } else { "b" };
        let payload = json!({ "x": id, "y": 0, "tenant": tenant });
        Point::new(id, vec![1.0, 0.0, 0.0, 0.0], Some(payload))
    }))
    .expect("test: upsert");
    docs.add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
        .expect("test: add edge");
    db.create_graph_collection("kg", GraphSchema::schemaless())
        .expect("test: graph");
    let kg = db.get_graph_collection("kg").expect("test: kg");
    for id in [1, 2] {
        kg.upsert_node_payload(id, &json!({ "x": id }))
            .expect("test: node");
    }
    let fx = Fixture {
        _dir: dir,
        db: Arc::new(db),
        reads,
    };
    fx.set(policy);
    fx
}

impl Fixture {
    fn set(&self, policy: Policy) {
        *self.reads.policy.lock().expect("test: policy") = policy;
        self.reads.asked.lock().expect("test: asked").clear();
    }

    fn run(&self, sql: &str) -> velesdb_core::Result<Vec<SearchResult>> {
        self.db
            .execute_query(&Parser::parse(sql).expect("test: parse"), &HashMap::new())
    }

    /// Each stored row's id and `y`, read under an allow.
    fn stored(&self) -> Vec<(u64, i64)> {
        self.set(Policy::Allow);
        let rows = self
            .run("SELECT * FROM docs ORDER BY x LIMIT 50")
            .expect("test: read back");
        rows.iter()
            .map(|row| {
                let payload = row.point.payload.as_ref().expect("test: payload");
                (row.point.id, payload["y"].as_i64().expect("test: y"))
            })
            .collect()
    }
}

fn payloads(rows: &[SearchResult]) -> Vec<Value> {
    rows.iter()
        .map(|row| row.point.payload.clone().unwrap_or_default())
        .collect()
}

const UNTOUCHED: [(u64, i64); 6] = [(1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0)];

#[test]
fn under_denial_a_write_that_selects_rows_is_refused_and_writes_nothing() {
    let fx = fixture(Policy::Deny);
    for sql in [
        "UPDATE docs SET y = 1 WHERE x > 2",
        "UPDATE docs SET y = 1 WHERE x > 100",
        "UPDATE docs SET y = 1",
        "DELETE FROM docs WHERE x > 2",
        "DELETE FROM docs WHERE x > 100",
        "DELETE FROM docs WHERE id = 3",
        "DELETE FROM docs WHERE id IN (3, 99)",
    ] {
        let refused = fx.run(sql).expect_err(sql);
        assert_eq!(refused.code(), "VELES-037", "{sql}");
        assert!(refused.to_string().contains("reads denied"), "{sql}");
    }
    assert_eq!(fx.stored(), UNTOUCHED);
}

#[test]
fn a_scoped_update_writes_and_counts_the_rows_of_its_scope_only() {
    let fx = fixture(Policy::Scope("tenant = 'a'"));
    let count = |sql: &str| payloads(&fx.run(sql).expect(sql));
    let matched = count("UPDATE docs SET y = 1 WHERE x < 5");
    assert_eq!(matched, [json!({ "affected_count": 2 })]);
    let outside = count("UPDATE docs SET y = 9 WHERE id = 2");
    assert_eq!(outside, [json!({ "affected_count": 0 })]);
    let absent = count("UPDATE docs SET y = 9 WHERE id = 99");
    assert_eq!(outside, absent, "an out-of-scope row is as one not there");
    assert_eq!(
        fx.stored(),
        [(1, 1), (2, 0), (3, 1), (4, 0), (5, 0), (6, 0)]
    );
}

#[test]
fn a_scoped_update_without_a_where_writes_its_scope() {
    let fx = fixture(Policy::Scope("tenant = 'a'"));
    let rows = fx.run("UPDATE docs SET y = 1").expect("test: update");
    assert_eq!(payloads(&rows), [json!({ "affected_count": 3 })]);
    assert_eq!(
        fx.stored(),
        [(1, 1), (2, 0), (3, 1), (4, 0), (5, 1), (6, 0)]
    );
}

#[test]
fn a_scope_without_a_filter_reads_as_an_allow() {
    let fx = fixture(Policy::Tenant);
    let rows = fx
        .run("UPDATE docs SET y = 1 WHERE x < 3")
        .expect("test: update");
    let ids: Vec<u64> = rows.iter().map(|row| row.point.id).collect();
    assert_eq!(ids, [1, 2]);
}

/// An `OR` in the caller's WHERE must not reach around the scope.
#[test]
fn a_scoped_delete_removes_the_rows_of_its_scope_only() {
    for (sql, left) in [
        ("DELETE FROM docs WHERE x < 4", vec![2, 4, 5, 6]),
        ("DELETE FROM docs WHERE x = 1 OR x > 1", vec![2, 4, 6]),
        ("DELETE FROM docs WHERE id = 2", vec![1, 2, 3, 4, 5, 6]),
        ("DELETE FROM docs WHERE id IN (1, 2)", vec![2, 3, 4, 5, 6]),
    ] {
        let fx = fixture(Policy::Scope("tenant = 'a'"));
        assert!(fx.run(sql).expect(sql).is_empty(), "{sql}");
        let ids: Vec<u64> = fx.stored().iter().map(|row| row.0).collect();
        assert_eq!(ids, left, "{sql}");
    }
}

/// A scope may qualify its columns with the collection it scopes, as on a
/// SELECT: a negated one must not turn into a match of every row.
#[test]
fn a_scope_qualified_with_its_own_collection_narrows_a_write_too() {
    let fx = fixture(Policy::Scope("docs.tenant != 'b'"));
    let read = fx.run("SELECT * FROM docs LIMIT 50").expect("test: read");
    assert_eq!(read.len(), 3);
    let rows = fx.run("UPDATE docs SET y = 1").expect("test: update");
    assert_eq!(payloads(&rows), [json!({ "affected_count": 3 })]);
    assert_eq!(
        fx.stored(),
        [(1, 1), (2, 0), (3, 1), (4, 0), (5, 1), (6, 0)]
    );
}

#[test]
fn delete_edge_answers_a_scope_as_select_edges_does() {
    let fx = fixture(Policy::Scope("tenant = 'a'"));
    let code = |sql: &str| fx.run(sql).expect_err(sql).code();
    let read = code("SELECT EDGES FROM docs");
    assert_eq!(code("DELETE EDGE 100 FROM docs"), read);
    assert_eq!(code("DELETE EDGE 999 FROM docs"), read);
    fx.set(Policy::Allow);
    let removed = fx.run("DELETE EDGE 100 FROM docs").expect("test: delete");
    assert_eq!(payloads(&removed)[0]["deleted"], json!(true));
}

/// A referential check on ids the caller supplies: no read of its own.
#[test]
fn insert_edge_asks_no_read() {
    let fx = fixture(Policy::Deny);
    fx.run("INSERT EDGE INTO docs (source = 1, target = 3, label = 'REL')")
        .expect("test: insert edge");
    assert!(fx.reads.asked.lock().expect("test: asked").is_empty());
}

#[test]
fn a_truncate_runs_and_withholds_its_counts_unless_readable_unscoped() {
    for policy in [Policy::Deny, Policy::Scope("tenant = 'a'")] {
        for table in ["docs", "kg"] {
            let fx = fixture(policy);
            let rows = fx.run(&format!("TRUNCATE {table}")).expect("test: run");
            assert!(rows.is_empty(), "no count of {table}: {rows:?}");
            fx.set(Policy::Allow);
            let read = format!("SELECT * FROM {table} LIMIT 9");
            assert!(fx.run(&read).expect("test: read").is_empty(), "{table}");
        }
    }
    let fx = fixture(Policy::Allow);
    let rows = fx.run("TRUNCATE docs").expect("test: truncate");
    assert_eq!(payloads(&rows), [json!({ "deleted_count": 6 })]);
    let rows = fx.run("TRUNCATE kg").expect("test: truncate");
    let counts = json!({ "deleted_nodes": 2, "deleted_edges": 0, "deleted_count": 2 });
    assert_eq!(payloads(&rows), [counts]);
}

#[test]
fn each_collection_a_write_reads_is_asked_about_once() {
    for sql in [
        "UPDATE docs SET y = 1 WHERE x > 2",
        "UPDATE docs SET y = 1 WHERE x = (SELECT MAX(x) FROM docs)",
        "DELETE FROM docs WHERE x = (SELECT MAX(x) FROM docs)",
        "TRUNCATE docs",
    ] {
        let fx = fixture(Policy::Allow);
        fx.run(sql).expect(sql);
        let asked = fx.reads.asked.lock().expect("test: asked").clone();
        assert_eq!(asked, ["docs"], "{sql}");
    }
}

/// The engine's own writes — a memory's expiry — are not a caller's
/// statement: a policy that denies every read does not stop them. The passes
/// `auto_expire` runs after it (consolidation, eviction) list the memories
/// through their gated reads, so the call reports that refusal.
#[test]
fn a_maintenance_write_runs_under_a_denial() {
    let fx = fixture(Policy::Allow);
    let memory = AgentMemory::with_dimension(Arc::clone(&fx.db), 4).expect("test: memory");
    memory
        .semantic()
        .store_with_ttl(1, "gone", &[1.0, 0.0, 0.0, 0.0], 1)
        .expect("test: store");
    let stored = fx
        .db
        .get_vector_collection(memory.semantic().collection_name())
        .expect("test: collection");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(stored.all_ids(), [1], "expired, not yet removed");
    fx.set(Policy::Deny);
    let refused = memory.auto_expire().expect_err("test: a gated listing");
    assert!(refused.to_string().contains("reads denied"), "{refused}");
    assert!(stored.all_ids().is_empty(), "the expired point is gone");
}
