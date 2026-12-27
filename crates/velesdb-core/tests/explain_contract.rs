//! The EXPLAIN contract on core's three entry points, one table for every
//! surface: `conformance/explain_contract_cases.json`
//! (`docs/VELESQL_SPEC.md`, EXPLAIN).
//!
//! - `explain_query_with_params` plans a read: SELECT (compound, JOIN,
//!   subquery, aggregation), MATCH, SELECT EDGES, or the read an `EXPLAIN`
//!   statement carries. A write is refused (`EXPLAIN plans a read`), and so
//!   are `DESCRIBE` and `SHOW` (`nothing to plan`). Plan-only binds no
//!   parameter: a missing one is not an error, an extra one is ignored.
//! - `explain_analyze_query` runs the same reads and reports what ran;
//!   it refuses what the plan refuses, so it never runs a write, and it binds
//!   the parameters the statement needs (`VELES-038` when one is missing).
//!   `actual_rows` is the rows the statement returns.
//! - the statement text `EXPLAIN <read>` runs as one row holding the plan;
//!   the grammar admits a read only, so `EXPLAIN <write>`, `EXPLAIN
//!   DESCRIBE` and `EXPLAIN EXPLAIN` are syntax errors.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Error, GraphEdge, Point};

type Params = HashMap<String, Value>;

fn table() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/explain_contract_cases.json");
    let text = std::fs::read_to_string(path).expect("test: read the table");
    serde_json::from_str(&text).expect("test: table JSON")
}

/// `docs` and `other`: points 1..6, `cat` `a` (even) / `b` (odd), `x = id`,
/// an edge 1 -> 2 labelled `REL`.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert((1..=6_u8).map(|id| {
                let cat = if id.is_multiple_of(2) { "a" } else { "b" };
                Point::new(
                    u64::from(id),
                    vec![1.0, f32::from(id) * 0.1, 0.0, 0.0],
                    Some(json!({"cat": cat, "x": id})),
                )
            }))
            .expect("test: upsert");
        collection
            .add_edge(GraphEdge::new(100, 1, 2, "REL").expect("test: edge"))
            .expect("test: add edge");
    }
    (dir, db)
}

/// The class of an outcome, as the table names it; `refusal` are the words
/// of an `invalid` one.
fn class<T>(outcome: &velesdb_core::Result<T>, refusal: Option<&str>) -> String {
    let error = match outcome {
        Ok(_) => return "ok".to_string(),
        Err(Error::QueryParameter { .. }) => return "unbound".to_string(),
        Err(Error::CollectionNotFound(_)) => return "missing".to_string(),
        Err(error) => error,
    };
    let message = error.to_string();
    [
        ("EXPLAIN plans a read", "write"),
        ("nothing to plan", "nothing"),
    ]
    .into_iter()
    .chain(refusal.map(|words| (words, "invalid")))
    .find(|(needle, _)| matches!(error, Error::Query(_)) && message.contains(needle))
    .map_or_else(
        || format!("unexpected: {error}"),
        |(_, class)| class.to_string(),
    )
}

fn params_of(case: &Value, table: &Value) -> Params {
    let params = case.get("params").unwrap_or(&table["default_params"]);
    serde_json::from_value(params.clone()).expect("test: params")
}

/// The class of an entry point's answer to `sql`: `syntax` when the
/// grammar refuses the text, else the class of what it answers.
fn class_of<T, E>(answer: &Result<velesdb_core::Result<T>, E>, refusal: Option<&str>) -> String {
    answer
        .as_ref()
        .map_or_else(|_| "syntax".to_string(), |outcome| class(outcome, refusal))
}

/// What `case` answers on core's three entry points that the table does
/// not say.
fn case_mismatches(db: &Database, case: &Value, params: &Params) -> Vec<String> {
    let (name, sql) = (&case["name"], case["sql"].as_str().expect("test: sql"));
    let query = Parser::parse(sql);
    let plan = query
        .as_ref()
        .map(|q| db.explain_query_with_params(q, params));
    let analyze = query.as_ref().map(|q| db.explain_analyze_query(q, params));
    let text = Parser::parse(&format!("EXPLAIN {sql}")).map(|q| db.execute_query(&q, params));
    let refusal = case["refusal"].as_str();
    let classes = [
        ("plan", class_of(&plan, refusal)),
        ("analyze", class_of(&analyze, refusal)),
        ("text", class_of(&text, refusal)),
    ];
    let mut wrong: Vec<String> = classes
        .iter()
        .filter(|(entry, got)| *got != case[*entry])
        .map(|(entry, got)| format!("{name} {entry}: {got}, table says {}", case[*entry]))
        .collect();
    if let (Some(expected), Ok(Ok(output))) = (case.get("actual_rows"), &analyze) {
        if json!(output.actual_stats.as_ref().map(|s| s.actual_rows)) != *expected {
            wrong.push(format!("{name} actual_rows: {:?}", output.actual_stats));
        }
    }
    let tree = match &plan {
        Ok(Ok(plan)) => plan.to_tree(),
        _ => String::new(),
    };
    for collection in case["tree_mentions"].as_array().into_iter().flatten() {
        let named = collection.as_str().expect("test: name");
        if !tree.contains(named) {
            wrong.push(format!("{name} tree does not name {named}: {tree:?}"));
        }
    }
    wrong
}

/// Every case, on every entry point, answers what the table says.
#[test]
fn every_entry_point_answers_the_table() {
    let table = table();
    let (_dir, db) = fixture();
    let wrong: Vec<String> = table["cases"]
        .as_array()
        .expect("test: cases")
        .iter()
        .flat_map(|case| case_mismatches(&db, case, &params_of(case, &table)))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // No case wrote: every collection is there, `docs` with its 6 points.
    let docs = db.get_vector_collection("docs").expect("docs still exists");
    assert_eq!(docs.len(), 6, "a case wrote to docs");
    assert!(
        db.get_vector_collection("fresh").is_none(),
        "a case created a collection"
    );
}

/// Plain EXPLAIN shows the PLANNED path, and EXPLAIN ANALYZE returns that
/// same plan, with what ran beside it in `actual_stats`: `actual_rows` is the
/// rows the statement returns, and `executed_filter_strategy` names the path
/// the executor took when it differs from the plan's estimate
/// (`tests/explain_executed_strategy.rs` pins each executed strategy).
#[test]
fn analyze_returns_the_planned_path_and_what_ran() {
    let (_dir, db) = fixture();
    let query = Parser::parse("SELECT * FROM docs WHERE vector NEAR $v AND x > 4 LIMIT 5")
        .expect("test: parse");
    let params = params_of(&json!({}), &table());
    let output = db
        .explain_analyze_query(&query, &params)
        .expect("test: analyze");
    let stats = output.actual_stats.expect("test: stats");
    assert_eq!(stats.actual_rows, 2, "the rows the statement returns");
    let plan = db
        .explain_query_with_params(&query, &params)
        .expect("test: plan");
    assert_eq!(
        (output.plan.root, output.plan.filter_strategy),
        (plan.root, plan.filter_strategy),
        "the plan ANALYZE reports is the plain EXPLAIN plan"
    );
}
