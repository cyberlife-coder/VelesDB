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

/// The reviewer's corpus, every shape the engines run, shared with the WASM
/// executor's differential test: `conformance/read_gate_corpus.json`.
fn corpus() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/read_gate_corpus.json");
    let text = std::fs::read_to_string(path).expect("test: read the corpus");
    let corpus: serde_json::Value = serde_json::from_str(&text).expect("test: corpus JSON");
    serde_json::from_value(corpus["statements"].clone()).expect("test: statements")
}

/// The read gate decides exactly the collections `read_collections()`
/// lists — a MATCH's own target aside, which its `_collection` parameter
/// names, not the statement — and `gate_reads()`, the list an engine
/// without core's `Database` (WASM) decides from, lists them too.
#[test]
fn the_gate_decides_exactly_what_read_collections_lists() {
    let (_dir, db, recorder) = fixture();
    let params = params();
    for sql in &corpus() {
        let query = Parser::parse(sql).expect("test: parse");
        let mut listed: BTreeSet<String> = query.read_collections().into_iter().collect();
        let gate_reads: BTreeSet<String> = query
            .gate_reads(&params)
            .expect("test: gate reads")
            .iter()
            .map(|read| read.collection.to_string())
            .collect();
        let outcome = db.execute_statement(&query, &params);
        assert!(outcome.is_ok(), "{sql}: {:?}", outcome.err());
        if reads_a_match(&query) {
            listed.insert("docs".to_string());
        }
        assert_eq!(gate_reads, listed, "{sql}: gate_reads");
        assert_eq!(recorder.take(), listed, "{sql}");
    }
}

/// Whether `query` is a MATCH, or an EXPLAIN of one.
fn reads_a_match(query: &velesdb_core::velesql::Query) -> bool {
    match &query.introspection {
        Some(velesdb_core::velesql::IntrospectionStatement::Explain(inner)) => {
            inner.is_match_query()
        }
        _ => query.is_match_query(),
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

/// A JOIN reads past one collection's rows even when it joins that
/// collection, and a scalar subquery needs the database: the collection's
/// aggregate API refuses both as its query API does, with the same words. It
/// aggregated its own rows as if neither were written.
#[test]
fn a_collection_api_joins_and_resolves_nothing() {
    let (_dir, db, _recorder) = fixture();
    let params = params();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let any = db.get_any_collection("docs").expect("test: any");
    for tail in [
        "JOIN other ON docs.id = other.id",
        "JOIN docs AS b ON docs.id = b.x",
        "RIGHT JOIN docs AS b ON docs.id = b.id WHERE b.x = 1",
        "JOIN other USING (id, x)",
        "WHERE x < (SELECT MIN(x) FROM third)",
        "WHERE x < (SELECT MAX(x) FROM docs)",
    ] {
        let rows = Parser::parse(&format!("SELECT * FROM docs {tail}")).expect("test: parse");
        let rows = docs.execute_query(&rows, &params).expect_err(tail);
        let count = Parser::parse(&format!("SELECT COUNT(*) FROM docs {tail}"));
        let count = count.expect("test: parse");
        for refused in [
            docs.execute_aggregate(&count, &params),
            any.execute_aggregate(&count, &params),
        ] {
            assert_eq!(refused.expect_err(tail).to_string(), rows.to_string());
        }
        assert_eq!(rows.code(), "VELES-010", "{tail}");
    }
    for (sql, count) in [
        ("SELECT COUNT(*) AS n FROM docs", 6),
        ("SELECT COUNT(*) AS n FROM vectors AS d WHERE d.x > 2", 4),
        ("SELECT COUNT(*) AS n FROM vectors WHERE vectors.x > 2", 4),
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        let own = docs
            .execute_aggregate(&query, &params)
            .expect("test: own rows");
        assert_eq!(own, json!({"n": count}), "{sql}");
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

/// A collection's own query API runs a SELECT and a MATCH. Any other
/// statement holds no rows of its own to answer: it was answered with rows of
/// the collection, a `DELETE` having deleted none of them.
#[test]
fn a_collection_api_runs_a_select_or_a_match_and_nothing_else() {
    let (_dir, db, _recorder) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    for sql in [
        "DELETE FROM docs WHERE id = 1",
        "UPDATE docs SET x = 9 WHERE id = 1",
        "INSERT INTO docs (id, vector, x) VALUES (9, $v, 9)",
        "SELECT EDGES FROM docs",
        "DESCRIBE COLLECTION docs",
        "FLUSH",
        "DROP COLLECTION docs",
        "EXPLAIN SELECT * FROM docs",
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        for (api, answer) in [
            (
                "rows",
                docs.execute_query(&query, &params()).map(|r| r.len()),
            ),
            (
                "text",
                docs.execute_query_str(sql, &params()).map(|r| r.len()),
            ),
            (
                "aggregate",
                docs.execute_aggregate(&query, &params()).map(|_| 0),
            ),
        ] {
            let refusal = answer.expect_err(&format!("{api}: {sql}")).to_string();
            assert!(refusal.contains("SELECT"), "{api}: {sql}: {refusal}");
        }
    }
    assert_eq!(docs.len(), 6, "nothing was written");
}

/// `EXPLAIN ANALYZE` through a collection runs what its query API runs, and
/// plans the read an `EXPLAIN` statement carries. It counted the rows of the
/// collection for every other statement.
#[test]
fn a_collection_analyzes_what_its_query_api_runs() {
    let (_dir, db, _recorder) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let analyze = |sql: &str| {
        let query = Parser::parse(sql).expect("test: parse");
        docs.explain_analyze_query(&query, &params())
    };
    for sql in [
        "DELETE FROM docs WHERE id = 1",
        "SELECT EDGES FROM docs",
        "DESCRIBE COLLECTION docs",
        "TRUNCATE docs",
        "EXPLAIN SELECT COUNT(*) FROM docs",
        "SELECT * FROM docs JOIN docs AS o ON docs.id = o.id",
        "SELECT * FROM docs WHERE x < (SELECT MIN(x) FROM third)",
    ] {
        let refusal = analyze(sql).expect_err(sql).to_string();
        assert!(refusal.contains("VELES-010"), "{sql}: {refusal}");
    }
    for sql in [
        "SELECT * FROM docs WHERE x > 4",
        "EXPLAIN SELECT * FROM docs WHERE x > 4",
    ] {
        let actual = analyze(sql).expect(sql).actual_stats;
        assert_eq!(actual.expect("test: stats").actual_rows, 2, "{sql}");
    }
    assert_eq!(docs.len(), 6, "nothing was written");
}

/// A query built by hand that holds two statements runs neither: a MATCH
/// beside a `DROP` dropped the collection, unchecked.
#[test]
fn a_query_that_holds_two_statements_runs_neither() {
    let (_dir, db, _recorder) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    for (second, sql) in [
        ("DROP COLLECTION docs", "MATCH (a:L)-[:REL]->(b) RETURN a"),
        ("DELETE FROM docs WHERE id = 1", "MATCH (a:L) RETURN a"),
        ("DELETE FROM docs WHERE id = 1", "SELECT * FROM docs"),
        ("EXPLAIN SELECT * FROM docs", "SELECT * FROM docs"),
    ] {
        let first = Parser::parse(sql).expect("test: parse");
        let mut query = Parser::parse(second).expect("test: parse");
        query.select = first.select;
        query.match_clause = first.match_clause;
        for refusal in [
            db.execute_query(&query, &params()).map(drop),
            db.execute_statement(&query, &params()).map(drop),
            docs.execute_query(&query, &params()).map(drop),
        ] {
            let refusal = refusal.expect_err(second).to_string();
            assert!(refusal.contains("VELES-010"), "{sql}, {second}: {refusal}");
        }
    }
    let kept = db.get_vector_collection("docs").expect("test: kept");
    assert_eq!(kept.len(), 6);
}

/// An aggregation is a SELECT. A MATCH holds none, and what a hand-built
/// query sets beside one runs on no entry point: it was aggregated, without
/// the checks a SELECT passes.
#[test]
fn a_match_is_not_aggregated() {
    let (_dir, db, _recorder) = fixture();
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let plain = Parser::parse("MATCH (a:L)-[:REL]->(b) RETURN a").expect("test: parse");
    let mut beside = plain.clone();
    let select = "SELECT COUNT(*) FROM docs JOIN docs AS o ON docs.x = docs.id";
    beside.select = Parser::parse(select).expect("test: parse").select;
    for query in [&plain, &beside] {
        for answer in [
            db.execute_aggregate(query, &params()),
            docs.execute_aggregate(query, &params()),
        ] {
            let refusal = answer.expect_err("test: a MATCH").to_string();
            assert!(refusal.contains("aggregates a SELECT"), "{refusal}");
        }
        let rows = db.execute_query(query, &params()).expect("test: rows");
        assert_eq!(rows.len(), 1, "the MATCH runs");
    }
}
