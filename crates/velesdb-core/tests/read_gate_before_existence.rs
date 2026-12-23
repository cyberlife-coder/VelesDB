//! The read gate answers before the collections a statement reads are looked
//! up: a caller denied the read of a collection gets the denial
//! (`VELES-037`) whether that collection exists or not, on every entry point
//! that reads one — a run, a routed run, a collection handle's run, a bare
//! MATCH clause, EXPLAIN and EXPLAIN ANALYZE — and at every place a statement
//! names one.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use velesdb_core::velesql::{Parser, Query};
use velesdb_core::{
    AccessDecision, Database, DatabaseObserver, DistanceMetric, Error, Point, QueryAccessContext,
    Result,
};

type Params = HashMap<String, serde_json::Value>;

/// The two collections the caller may not read: one the database holds, one
/// it does not.
const HELD: &str = "held";
const ABSENT: &str = "absent";

/// Denies every read of a collection but `docs` and `gone`.
struct OnlyDocs;

impl DatabaseObserver for OnlyDocs {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> Result<AccessDecision> {
        if ["docs", "gone"].contains(&ctx.collection) {
            return Ok(AccessDecision::Allow);
        }
        Ok(AccessDecision::Deny(Error::AccessDenied("denied".into())))
    }
}

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), Arc::new(OnlyDocs)).expect("test: open");
    for name in ["docs", HELD] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        db.get_vector_collection(name)
            .expect("test: collection")
            .upsert([Point::new(1, vec![1.0, 0.0], Some(json!({ "x": 1 })))])
            .expect("test: upsert");
    }
    (dir, db)
}

/// Every place a statement names a collection it reads; `{}` is the name.
const READS: [&str; 13] = [
    "SELECT * FROM {}",
    "SELECT COUNT(*) FROM {}",
    "SELECT * FROM {} WHERE x = (SELECT MAX(x) FROM docs)",
    "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM {})",
    "SELECT COUNT(*) FROM docs WHERE x = (SELECT MAX(x) FROM {})",
    "SELECT * FROM docs JOIN {} ON docs.id = {}.id",
    "SELECT COUNT(*) FROM docs JOIN {} ON docs.id = {}.id",
    "SELECT * FROM docs UNION SELECT * FROM {}",
    "SELECT EDGES FROM {}",
    "MATCH (a@docs)-[:R]->(b@{}) RETURN a",
    "MATCH (a@{})-[:R]->(b) RETURN a",
    // The gate decides every read before the first lookup: `gone`, which the
    // caller may read and which does not exist, is not the answer.
    "SELECT * FROM gone UNION SELECT * FROM {}",
    "SELECT * FROM gone JOIN {} ON gone.id = {}.id",
];

/// What each entry point answers a read with, by name.
fn answers(db: &Database, query: &Query, params: &Params) -> Vec<(&'static str, Result<()>)> {
    let run = if query.is_aggregation() {
        db.execute_aggregate(query, params).map(drop)
    } else {
        db.execute_query(query, params).map(drop)
    };
    let explain = db.explain_query_with_params(query, params);
    let analyze = db.explain_analyze_query(query, params);
    let mut answers = vec![
        ("run", run),
        ("routed", db.execute_statement(query, params).map(drop)),
        ("EXPLAIN", explain.map(drop)),
        ("EXPLAIN ANALYZE", analyze.map(drop)),
    ];
    if let (Some(clause), Some(target)) = (&query.match_clause, params.get("_collection")) {
        let target = target.as_str().expect("test: a name");
        let matched = db.match_query(target, clause, params, None);
        answers.push(("match_query", matched.map(drop)));
    }
    answers
}

/// The codes other than the denial's that a read of `name` answers.
fn leaks(db: &Database, name: &str) -> Vec<String> {
    let mut statements: Vec<(String, Params)> = READS
        .iter()
        .map(|sql| (sql.replace("{}", name), Params::new()))
        .collect();
    for (target, annotation) in [(name, "docs"), ("docs", name), ("gone", name)] {
        let sql = format!("MATCH (a)-[:R]->(b@{annotation}) RETURN a");
        let params = Params::from([("_collection".to_string(), json!(target))]);
        statements.push((sql, params));
    }
    statements
        .iter()
        .flat_map(|(sql, params)| {
            let query = Parser::parse(sql).expect(sql);
            answers(db, &query, params)
                .into_iter()
                .filter_map(move |(entry, answer)| {
                    let code = answer.map_or_else(|e| e.code().to_string(), |()| "ok".to_string());
                    (code != "VELES-037").then(|| format!("{entry}: {code}: {sql}"))
                })
        })
        .collect()
}

#[test]
fn a_denied_caller_gets_the_denial_whether_the_collection_exists_or_not() {
    let (_dir, db) = fixture();
    let leaked: Vec<String> = [HELD, ABSENT]
        .iter()
        .flat_map(|name| leaks(&db, name))
        .collect();
    assert!(leaked.is_empty(), "{}", leaked.join("\n"));
}

/// The handle of a collection the caller may not read answers the same
/// whether the database holds it or not.
#[test]
fn a_denied_handle_read_gets_the_denial_whether_the_collection_exists_or_not() {
    let (_dir, db) = fixture();
    for name in [HELD, ABSENT] {
        for sql in [
            format!("SELECT * FROM {name}"),
            format!("SELECT COUNT(*) FROM {name}"),
            format!("SELECT EDGES FROM {name}"),
            "MATCH (a)-[:R]->(b) RETURN a".to_string(),
        ] {
            let query = Parser::parse(&sql).expect("test: parse");
            let refused = db.execute_handle_read(name, &query, &Params::new());
            assert_eq!(
                refused.expect_err(&sql).code(),
                "VELES-037",
                "{name}: {sql}"
            );
        }
    }
}

/// What the statement alone refuses says nothing about a collection: it is
/// answered before the read gate and before a scalar subquery is read, on
/// every entry point.
#[test]
fn a_statement_no_engine_runs_is_refused_before_the_gate() {
    let (_dir, db) = fixture();
    let two = "vector SPARSE_NEAR {1: 0.5} AND vector SPARSE_NEAR {2: 0.5}";
    for name in [HELD, ABSENT] {
        let params = Params::from([("_collection".to_string(), json!(name))]);
        for sql in [
            format!("SELECT * FROM {name} WHERE {two}"),
            format!("SELECT COUNT(*) FROM {name} WHERE {two}"),
            format!("SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM {name}) AND {two}"),
            format!("SELECT COUNT(*) FROM docs WHERE x = (SELECT MAX(x) FROM {name}) AND {two}"),
            format!("SELECT COUNT(*) FROM docs JOIN {name} USING (id, x)"),
            "MATCH (a)-[r:R]->(b) WHERE r.t MATCH 'a' RETURN a".to_string(),
        ] {
            let query = Parser::parse(&sql).expect(&sql);
            let mut answers = answers(&db, &query, &params);
            let handle = db.execute_handle_read("docs", &query, &Params::new());
            answers.push(("handle", handle.map(drop)));
            for (entry, answer) in answers {
                assert_eq!(
                    answer.expect_err(&sql).code(),
                    "VELES-010",
                    "{entry}: {sql}"
                );
            }
        }
    }
}

/// A handle's statement naming another collection asks the gate for that
/// name first: `docs`'s handle tells a caller who may not read it nothing
/// about whether it exists.
#[test]
fn a_handle_read_naming_a_denied_collection_gets_the_denial_whether_it_exists_or_not() {
    let (_dir, db) = fixture();
    for name in [HELD, ABSENT] {
        for sql in [
            format!("SELECT * FROM {name}"),
            format!("EXPLAIN SELECT * FROM {name}"),
            format!("SELECT COUNT(*) FROM {name}"),
            format!("SELECT EDGES FROM {name}"),
        ] {
            let query = Parser::parse(&sql).expect(&sql);
            let ran = db.execute_handle_read("docs", &query, &Params::new());
            assert_eq!(ran.expect_err(&sql).code(), "VELES-037", "{sql}");
            let scoped = db.scope_handle_read("docs", &query);
            assert_eq!(scoped.expect_err(&sql).code(), "VELES-037", "{sql}");
        }
    }
}

/// The controls: a readable name the database holds is another handle's to
/// read, and one it does not hold is the nominal name of the handle's own.
#[test]
fn a_handle_read_naming_a_readable_collection_is_refused_only_when_it_exists() {
    let (_dir, db) = fixture();
    let query = Parser::parse("SELECT * FROM gone").expect("test: parse");
    let read = || db.execute_handle_read("docs", &query, &Params::new());
    assert_eq!(read().expect("test: nominal").into_rows().len(), 1);
    db.create_vector_collection("gone", 2, DistanceMetric::Cosine)
        .expect("test: create");
    assert_eq!(read().expect_err("test: held").code(), "VELES-010");
}

/// The control: with every named collection readable, the missing one is the
/// answer.
#[test]
fn a_caller_who_may_read_a_missing_collection_is_told_it_is_missing() {
    let (_dir, db) = fixture();
    let query = Parser::parse("SELECT * FROM gone").expect("test: parse");
    for (entry, answer) in answers(&db, &query, &Params::new()) {
        assert_eq!(answer.expect_err(entry).code(), "VELES-002", "{entry}");
    }
}
