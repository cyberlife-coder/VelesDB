//! A statement reads the collections `Query::read_collections` lists, and
//! the read gate decides exactly those: one walk owns both. A collection's
//! own query API reads that collection's rows alone, refusing what it cannot
//! answer for (an aggregation, a JOIN, a scalar subquery, an operand or a
//! MATCH `@collection` on another collection) rather than answering with
//! the wrong rows. A scalar subquery in a set-operation operand is resolved
//! and gated like one in the first SELECT.
#![cfg(feature = "persistence")]

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;
use velesdb_core::collection::GraphSchema;
use velesdb_core::velesql::Parser;
use velesdb_core::{
    AccessDecision, Database, DatabaseObserver, DistanceMetric, GraphEdge, Point,
    QueryAccessContext,
};

/// Every collection the read gate was asked about.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<String>>,
}

impl DatabaseObserver for Recorder {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        self.seen.lock().push(ctx.collection.to_string());
        Ok(AccessDecision::Allow)
    }
}

impl Recorder {
    fn take(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.seen.lock()).into_iter().collect()
    }
}

/// `docs`, `other` (x = 1..6) and `third` (x = 41..46), each with 6 points,
/// labels and one edge 1 -> 2.
fn fixture() -> (tempfile::TempDir, Database, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), recorder.clone()).expect("test: open");
    for (name, base) in [("docs", 0_u8), ("other", 0), ("third", 40)] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert((1..=6_u8).map(|id| {
                let cat = if id.is_multiple_of(2) { "a" } else { "b" };
                let payload = json!({"cat": cat, "x": id + base, "_labels": ["L"]});
                Point::new(
                    u64::from(id),
                    vec![1.0, f32::from(id) * 0.1, 0.0, 0.0],
                    Some(payload),
                )
            }))
            .expect("test: upsert");
        collection
            .add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
            .expect("test: add edge");
    }
    recorder.take();
    (dir, db, recorder)
}

fn params() -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("v".to_string(), json!([1.0, 0.1, 0.0, 0.0])),
        ("_collection".to_string(), json!("docs")),
    ])
}

/// The reviewer's corpus: every shape the engine runs.
const CORPUS: [&str; 24] = [
    "SELECT * FROM docs LIMIT 5",
    "SELECT * FROM docs JOIN other ON docs.id = other.id LIMIT 5",
    "SELECT * FROM docs LEFT JOIN other ON docs.id = other.id LIMIT 5",
    "SELECT * FROM docs AS d JOIN docs AS e ON d.id = e.id LIMIT 5",
    "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other)",
    "SELECT * FROM docs WHERE x IN ((SELECT MAX(x) FROM other))",
    "SELECT * FROM docs WHERE x > (SELECT MIN(x) FROM other WHERE x > (SELECT MIN(x) FROM third))",
    "SELECT * FROM docs WHERE x BETWEEN (SELECT MIN(x) FROM other) AND (SELECT MAX(x) FROM third)",
    "SELECT cat, COUNT(*) FROM docs GROUP BY cat HAVING COUNT(*) > (SELECT COUNT(*) FROM other)",
    "SELECT * FROM docs UNION SELECT * FROM other",
    "SELECT * FROM docs INTERSECT SELECT * FROM other",
    "SELECT * FROM docs EXCEPT SELECT * FROM third",
    "SELECT * FROM docs UNION SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other)",
    "SELECT * FROM docs WHERE x = 99 UNION SELECT * FROM other WHERE x = (SELECT MIN(x) FROM third)",
    "MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 5",
    "MATCH (a@other) RETURN a LIMIT 5",
    "MATCH (a)-[:REL]->(b@other) RETURN a, b LIMIT 5",
    "SELECT EDGES FROM other",
    "EXPLAIN SELECT * FROM docs JOIN other ON docs.id = other.id",
    "EXPLAIN SELECT * FROM docs UNION SELECT * FROM other",
    "EXPLAIN SELECT * FROM docs WHERE x < (SELECT MIN(x) FROM third)",
    "DESCRIBE COLLECTION other",
    "SHOW COLLECTIONS",
    "SELECT * FROM docs WHERE vector NEAR $v LIMIT 3 UNION SELECT * FROM other WHERE vector NEAR $v LIMIT 3",
];

/// The read gate decides exactly the collections `read_collections()`
/// lists — a MATCH's own target aside, which its `_collection` parameter
/// names, not the statement.
#[test]
fn the_gate_decides_exactly_what_read_collections_lists() {
    let (_dir, db, recorder) = fixture();
    let params = params();
    for sql in CORPUS {
        let query = Parser::parse(sql).expect("test: parse");
        let mut listed: BTreeSet<String> = query.read_collections().into_iter().collect();
        let outcome = db.execute_statement(&query, &params);
        assert!(outcome.is_ok(), "{sql}: {:?}", outcome.err());
        if query.is_match_query() {
            listed.insert("docs".to_string());
        }
        assert_eq!(recorder.take(), listed, "{sql}");
    }
}

/// A scalar subquery in a graph clause is refused before anything is read:
/// the graph engine compared it with nothing (`=` never held, `!=` always
/// did) and never read the collection it names, which the gate was not
/// asked about either.
#[test]
fn a_subquery_in_a_graph_clause_is_refused_before_any_read() {
    let (_dir, db, recorder) = fixture();
    for sql in [
        "MATCH (a) WHERE a.x = (SELECT MAX(x) FROM other) RETURN a LIMIT 5",
        "MATCH (a) WHERE a.x != (SELECT MAX(x) FROM docs) RETURN a LIMIT 50",
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        let refusal = db.execute_statement(&query, &params());
        assert!(
            refusal
                .as_ref()
                .is_err_and(|e| e.to_string().contains("[V010]")),
            "{sql}: {:?}",
            refusal.map(|read| read.into_rows().len())
        );
        assert!(recorder.take().is_empty(), "{sql}: the gate was asked");
    }
}

/// A scalar subquery in a set-operation operand is resolved before the
/// operand runs, through the gate: it used to run unresolved, compare
/// against nothing and return no row, the gate never asked about `third`.
#[test]
fn a_subquery_in_a_compound_operand_is_resolved_and_gated() {
    let (_dir, db, recorder) = fixture();
    let sql = "SELECT * FROM docs WHERE x = 99 UNION SELECT * FROM docs WHERE x < (SELECT MIN(x) FROM third)";
    let query = Parser::parse(sql).expect("test: parse");

    let rows = db.execute_query(&query, &params()).expect("test: query");

    let mut ids: Vec<u64> = rows.iter().map(|hit| hit.point.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6]);
    assert!(
        recorder.take().contains("third"),
        "the gate never decided `third`"
    );
}

/// What a collection's own query API refuses: each shape reads past the
/// collection, or needs the database to answer.
const PAST_THE_COLLECTION: [&str; 6] = [
    "SELECT COUNT(*) FROM docs",
    "SELECT cat, COUNT(*) FROM docs GROUP BY cat",
    "SELECT * FROM docs UNION SELECT * FROM other",
    "SELECT * FROM docs JOIN other ON docs.id = other.id LIMIT 5",
    "SELECT * FROM docs WHERE x < (SELECT MIN(x) FROM third)",
    "MATCH (a@other) RETURN a LIMIT 3",
];

/// Every collection type's `execute_query` and `execute_query_str` refuse
/// a statement reading past the collection, with `VELES-010` naming where
/// to run it; a statement on the collection alone, its `FROM` nominal, runs.
#[test]
fn a_collection_api_reads_its_own_rows_alone() {
    let (_dir, db, _recorder) = fixture();
    db.create_graph_collection("g", GraphSchema::schemaless())
        .expect("test: graph");
    db.create_metadata_collection("m").expect("test: metadata");
    let params = params();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let graph = db.get_graph_collection("g").expect("test: g");
    let metadata = db.get_metadata_collection("m").expect("test: m");
    let any = db.get_any_collection("docs").expect("test: any");
    for sql in PAST_THE_COLLECTION {
        let query = Parser::parse(sql).expect("test: parse");
        for (surface, outcome) in [
            ("vector", docs.execute_query(&query, &params)),
            ("vector str", docs.execute_query_str(sql, &params)),
            ("graph", graph.execute_query(&query, &params)),
            ("graph str", graph.execute_query_str(sql, &params)),
            ("metadata", metadata.execute_query(&query, &params)),
            ("metadata str", metadata.execute_query_str(sql, &params)),
            ("any str", any.execute_query_str(sql, &params)),
        ] {
            let error = outcome.expect_err(&format!("{surface}: {sql} ran"));
            assert_eq!(error.code(), "VELES-010", "{surface}: {sql}: {error}");
        }
    }
    for sql in [
        "SELECT * FROM docs LIMIT 3",
        "SELECT * FROM vectors LIMIT 3",
    ] {
        let rows = docs
            .execute_query_str(sql, &params)
            .expect("test: own rows");
        assert_eq!(rows.len(), 3, "{sql}");
    }
}

/// `EXPLAIN ANALYZE` of an aggregation runs the aggregate engine: its
/// actual rows are the groups the statement returns, not the rows scanned.
#[test]
fn explain_analyze_of_an_aggregation_counts_its_groups() {
    let (_dir, db, _recorder) = fixture();
    for (sql, groups) in [
        ("SELECT COUNT(*) FROM docs", 1),
        ("SELECT cat, COUNT(*) FROM docs GROUP BY cat", 2),
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        let output = db
            .explain_analyze_query(&query, &params())
            .expect("test: explain analyze");
        let actual = output.actual_stats.expect("test: actual stats");
        assert_eq!(actual.actual_rows, groups, "{sql}");
    }
}
