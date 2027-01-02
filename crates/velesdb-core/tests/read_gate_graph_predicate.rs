//! A graph predicate of a `WHERE` walks nodes and edges that are no row of
//! its statement, so it is a graph read: the gate decides it as it decides a
//! `MATCH` statement on the same collection — a denial denies, a scope
//! refuses, since no row filter narrows a traversal.
//!
//! The leak it closes: node 1 is in the caller's scope, node 2 is not, and
//! `WHERE MATCH (c)-[:R]->(x {salary: 100})` answered whether the hidden
//! node's salary is 100.

#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::{CompareOp, Comparison, Condition, Parser, Value};
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, DistanceMetric, Error, GraphEdge,
    Point, QueryAccessContext, QueryOperationKind,
};

/// What the observer answers about the collection `c`.
#[derive(Clone, Copy, PartialEq)]
enum Policy {
    /// Every read runs.
    Allow,
    /// Every read is scoped to tenant `a`.
    Scope,
    /// Rows are scoped to tenant `a`, the graph is free to walk.
    ScopeRows,
    /// Rows are read, the graph is not.
    DenyGraph,
}

struct Gate {
    policy: Mutex<Policy>,
    asked: Mutex<Vec<(String, QueryOperationKind)>>,
}

impl DatabaseObserver for Gate {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        let read = (ctx.collection.to_string(), ctx.operation);
        self.asked.lock().push(read);
        let graph = ctx.operation == QueryOperationKind::GraphTraversal;
        let policy = *self.policy.lock();
        let mut scope = AccessScope::default();
        scope.filter = Some(Condition::Comparison(Comparison {
            column: "tenant".to_string(),
            operator: CompareOp::Eq,
            value: Value::String("a".to_string()),
        }));
        Ok(match policy {
            _ if ctx.collection != "c" => AccessDecision::Allow,
            Policy::DenyGraph if graph => {
                AccessDecision::Deny(Error::AccessDenied("no graph for you".to_string()))
            }
            Policy::Scope => AccessDecision::AllowWithScope(scope),
            Policy::ScopeRows if !graph => AccessDecision::AllowWithScope(scope),
            _ => AccessDecision::Allow,
        })
    }
}

/// `c`: node 1 (tenant a), node 2 (tenant b, salary 100), an edge between
/// them; `d`: two rows of its own.
fn fixture() -> (TempDir, Database, Arc<Gate>) {
    let gate = Arc::new(Gate {
        policy: Mutex::new(Policy::Allow),
        asked: Mutex::default(),
    });
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), gate.clone()).expect("test: open");
    for name in ["c", "d"] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let rows = vec![
            Point::new(1, vec![1.0, 0.0], Some(json!({"tenant": "a", "k": 1}))),
            Point::new(
                2,
                vec![0.0, 1.0],
                Some(json!({"tenant": "b", "k": 2, "salary": 100})),
            ),
        ];
        let collection = db.get_vector_collection(name).expect("test: get");
        collection.upsert(rows).expect("test: upsert");
        collection
            .add_edge(GraphEdge::new(1, 1, 2, "R").expect("test: edge"))
            .expect("test: add edge");
    }
    (dir, db, gate)
}

const GRAPH: &str = "MATCH (c)-[:R]->(x {salary: 100})";

/// Every place a statement can hold a graph predicate on `c`.
fn statements() -> Vec<String> {
    [
        "SELECT * FROM c WHERE {g} LIMIT 9",
        "SELECT * FROM c WHERE NOT {g} LIMIT 9",
        "SELECT * FROM c WHERE k = 1 OR (k = 2 AND {g}) LIMIT 9",
        "SELECT COUNT(*) FROM c WHERE {g}",
        "SELECT tenant, COUNT(*) FROM c WHERE {g} GROUP BY tenant",
        "SELECT * FROM c JOIN d ON c.k = d.k WHERE {g} LIMIT 9",
        "SELECT * FROM c RIGHT JOIN d ON c.k = d.k WHERE NOT {g} LIMIT 9",
        "SELECT * FROM c WHERE {g} UNION SELECT * FROM d",
        "SELECT * FROM d UNION SELECT * FROM c WHERE {g}",
        "SELECT * FROM d EXCEPT SELECT * FROM c WHERE {g}",
        "SELECT * FROM d WHERE k = (SELECT MAX(k) FROM c WHERE {g})",
        "SELECT * FROM d WHERE k = 1 UNION SELECT * FROM d WHERE k IN ((SELECT MAX(k) FROM c WHERE {g}))",
        "UPDATE d SET seen = 1 WHERE k = (SELECT MAX(k) FROM c WHERE {g})",
        "DELETE FROM d WHERE k = (SELECT MAX(k) FROM c WHERE {g})",
        "EXPLAIN SELECT * FROM c WHERE {g}",
        "EXPLAIN SELECT * FROM d UNION SELECT * FROM c WHERE {g}",
        "EXPLAIN SELECT * FROM d WHERE k = (SELECT MAX(k) FROM c WHERE {g})",
        "EXPLAIN ANALYZE SELECT * FROM c WHERE {g}",
        "EXPLAIN ANALYZE SELECT * FROM d JOIN c ON c.k = d.k WHERE d.k = (SELECT MAX(k) FROM c WHERE {g})",
    ]
    .iter()
    .map(|sql| sql.replace("{g}", GRAPH))
    .collect()
}

/// Runs `sql`; `EXPLAIN ANALYZE`, which the grammar does not hold, through
/// its entry point.
fn run(db: &Database, sql: &str) -> Result<(), Error> {
    let analyzed = sql.strip_prefix("EXPLAIN ANALYZE ");
    let query = Parser::parse(analyzed.unwrap_or(sql));
    let query = query.unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let params = HashMap::from([("_collection".to_string(), json!("c"))]);
    match analyzed {
        Some(_) => db.explain_analyze_query(&query, &params).map(|_| ()),
        None => db.execute_statement(&query, &params).map(|_| ()),
    }
}

fn code_and_text(outcome: Result<(), Error>) -> Option<(String, String)> {
    outcome.err().map(|e| (e.code().to_string(), e.to_string()))
}

/// GIVEN a policy a `MATCH` on `c` is refused under
/// WHEN a statement walks the same graph in a predicate
/// THEN it is refused with the same error, and what it writes is not written
#[test]
fn a_graph_predicate_is_refused_as_a_match_is() {
    let (_dir, db, gate) = fixture();
    for policy in [Policy::Scope, Policy::DenyGraph] {
        *gate.policy.lock() = policy;
        let refused = code_and_text(run(
            &db,
            "MATCH (c)-[:R]->(x {salary: 100}) RETURN x LIMIT 9",
        ));
        assert!(refused.is_some(), "a MATCH is refused");
        for sql in statements() {
            let planned = sql.starts_with("EXPLAIN");
            let answered = code_and_text(run(&db, &sql));
            if policy == Policy::Scope && planned {
                // A plan reads statistics no scope narrows: its row read is
                // refused first.
                assert_eq!(
                    answered.map(|(code, _)| code),
                    Some("VELES-009".into()),
                    "{sql}"
                );
            } else {
                assert_eq!(answered, refused, "{sql}");
            }
        }
        *gate.policy.lock() = Policy::Allow;
        let d = db.get_vector_collection("d").expect("test: get d");
        let kept = d.get(&[1, 2]).expect("test: read");
        assert!(
            kept.iter().flatten().all(|row| row
                .payload
                .as_ref()
                .is_some_and(|p| p.get("seen").is_none())),
            "nothing was written"
        );
        assert_eq!(kept.iter().flatten().count(), 2, "nothing was deleted");
    }
}

/// GIVEN a policy that allows the walk
/// WHEN a statement holds a graph predicate, or two
/// THEN the walk is asked about once, beside the read of the rows
#[test]
fn a_graph_predicate_is_asked_about_once() {
    let (_dir, db, gate) = fixture();
    let twice = format!("SELECT * FROM c WHERE {GRAPH} AND NOT MATCH (c)-[:S]->(y) LIMIT 9");
    for sql in statements().into_iter().chain([twice]) {
        gate.asked.lock().clear();
        run(&db, &sql).unwrap_or_else(|e| panic!("test: {sql}: {e}"));
        let asked = std::mem::take(&mut *gate.asked.lock());
        let of = |operation| {
            let read = ("c".to_string(), operation);
            asked.iter().filter(|known| **known == read).count()
        };
        assert_eq!(
            of(QueryOperationKind::GraphTraversal),
            1,
            "{sql}: {asked:?}"
        );
        assert_eq!(of(QueryOperationKind::Select), 1, "{sql}: {asked:?}");
    }
    gate.asked.lock().clear();
    run(&db, "SELECT * FROM c WHERE k = 1 LIMIT 9").expect("test: runs");
    assert_eq!(
        *gate.asked.lock(),
        [("c".to_string(), QueryOperationKind::Select)],
        "no graph predicate, no graph read"
    );
}

/// GIVEN rows scoped and a graph free to walk
/// WHEN a graph predicate filters the rows
/// THEN the scope narrows them, as it does without the predicate
#[test]
fn a_scope_on_the_rows_alone_still_narrows_them() {
    let (_dir, db, gate) = fixture();
    *gate.policy.lock() = Policy::ScopeRows;
    for (condition, ids) in [(GRAPH, vec![1]), ("NOT MATCH (c)-[:R]->(x)", vec![])] {
        let sql = format!("SELECT * FROM c WHERE {condition} LIMIT 9");
        let query = Parser::parse(&sql).expect("test: parse");
        let rows = db.execute_query(&query, &HashMap::new());
        let rows = rows.unwrap_or_else(|e| panic!("test: {sql}: {e}"));
        let found: Vec<u64> = rows.iter().map(|row| row.point.id).collect();
        assert_eq!(found, ids, "{sql}");
    }
}

/// An `UPDATE` or a `DELETE` holds no graph predicate of its own: its shape
/// is refused, whatever the policy.
#[test]
fn a_write_holds_no_graph_predicate() {
    let (_dir, db, gate) = fixture();
    for policy in [Policy::Allow, Policy::Scope, Policy::DenyGraph] {
        *gate.policy.lock() = policy;
        for sql in [
            format!("UPDATE c SET seen = 1 WHERE {GRAPH}"),
            format!("DELETE FROM c WHERE k = 1 AND {GRAPH}"),
        ] {
            assert!(run(&db, &sql).is_err(), "{sql}");
        }
    }
    *gate.policy.lock() = Policy::Allow;
    let c = db.get_vector_collection("c").expect("test: get c");
    assert_eq!(
        c.get(&[1, 2]).expect("test: read").iter().flatten().count(),
        2
    );
}

/// The walk of the statement lists the graph beside the rows, and the list of
/// collections names each once.
#[test]
fn the_walk_lists_the_graph_a_predicate_walks() {
    use velesdb_core::velesql::ReadAccess;
    let sql = format!("SELECT * FROM d UNION SELECT * FROM c WHERE {GRAPH}");
    let query = Parser::parse(&sql).expect("test: parse");
    assert_eq!(query.read_collections(), ["d", "c"]);
    let params = HashMap::new();
    let reads = query.gate_reads(&params).expect("test: gate reads");
    let reads: Vec<_> = reads.iter().map(|r| (r.collection, r.access)).collect();
    assert_eq!(
        reads,
        [
            ("d", ReadAccess::Select),
            ("c", ReadAccess::Select),
            ("c", ReadAccess::GraphTraversal)
        ]
    );
}
