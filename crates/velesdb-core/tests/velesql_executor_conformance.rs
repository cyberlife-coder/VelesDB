#![cfg(feature = "persistence")]
//! Executor-level `VelesQL` conformance (T2 of the core-parity remediation plan).
//!
//! The existing `velesql_parser_conformance` fixture only asserts that a query
//! *parses*. This suite goes further: it loads a fixed dataset, executes each
//! query through `velesdb-core` (the source of truth), and asserts the exact
//! result set — ROWS, COUNTS, and ORDERING. The golden ids in
//! `conformance/velesql_executor_cases.json` are the contract that other
//! executors (WASM, CLI) must reproduce, so a future divergence in
//! filtering/ordering/limit behaviour fails CI instead of going unnoticed.
//!
//! The fixture's `known_bugs` array carries the CORRECT expectation for a
//! former core bug, now fixed; `test_velesql_executor_known_bugs` locks it.
//!
//! The vector, DML and projection sections (`near_cases`, `fusion_cases`,
//! `rejected_cases`, `dml_cases`, `projection_cases`) pin the statement
//! families the WASM executor implements on its own, so a drift there fails
//! the WASM half of this suite (`velesql_executor_conformance_tests.rs`).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;
use tempfile::TempDir;
use velesdb_core::collection::graph::GraphEdge;
use velesdb_core::collection::search::query::projection::project_query_results;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

#[derive(Deserialize)]
struct Fixture {
    dataset: Dataset,
    cases: Vec<Case>,
    #[serde(default)]
    known_bugs: Vec<Case>,
    #[serde(default)]
    extra_collections: Vec<Dataset>,
    #[serde(default)]
    join_cases: Vec<Case>,
    #[serde(default)]
    aggregate_cases: Vec<AggregateCase>,
    #[serde(default)]
    setops_cases: Vec<Case>,
    #[serde(default)]
    match_cases: Vec<MatchCase>,
    /// MATCH statements a `vector NEAR` ranks.
    match_near_cases: Vec<MatchNearCase>,
    /// Vectors bound to `$name` in every vector, DML and projection case.
    #[serde(default)]
    query_params: HashMap<String, Value>,
    #[serde(default)]
    near_cases: Vec<Case>,
    #[serde(default)]
    fusion_cases: Vec<Case>,
    #[serde(default)]
    rejected_cases: Vec<RejectedCase>,
    #[serde(default)]
    dml_cases: Vec<DmlCase>,
    #[serde(default)]
    projection_cases: Vec<ProjectionCase>,
    #[serde(default)]
    vector_group_cases: Vec<VectorGroupCase>,
    #[serde(default)]
    null_order_cases: Vec<Case>,
    #[serde(default)]
    number_cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Dataset {
    collection: String,
    dimension: usize,
    metric: String,
    points: Vec<FixturePoint>,
}

#[derive(Deserialize)]
struct FixturePoint {
    id: u64,
    vector: Vec<f32>,
    payload: Value,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    query: String,
    expect_ids: Vec<u64>,
    /// Per-row scores, in `expect_ids` order, for cases a vector ranks.
    #[serde(default)]
    expect_scores: Option<Vec<f32>>,
}

/// A MATCH whose `WHERE` ranks its rows by a `vector NEAR`: the flattened
/// [`Case`] compares each row's id (the node the pattern binds) and score.
#[derive(Deserialize)]
struct MatchNearCase {
    /// Bindings added to `query_params`: the `_collection` the MATCH reads.
    #[serde(default)]
    params: HashMap<String, Value>,
    #[serde(flatten)]
    check: Case,
}

/// A query every executor must refuse (an error, not an empty result).
#[derive(Deserialize)]
struct RejectedCase {
    id: String,
    query: String,
    /// The code the refusal must carry in brackets: a validation code
    /// (`[V0xx]`) or core's error code (`[VELES-0xx]`).
    expected_code: String,
    /// Bindings added to `query_params` for this case alone.
    #[serde(default)]
    params: HashMap<String, Value>,
}

/// A vector GROUP BY (`NEAR` + GROUP BY), run through
/// [`Database::execute_query`], compared on the order of its groups: the
/// `group_column` value of each result row, in order.
#[derive(Deserialize)]
struct VectorGroupCase {
    id: String,
    query: String,
    group_column: String,
    expect_order: Vec<Value>,
    /// Each group's row (its payload), in order, when the case pins it.
    #[serde(default)]
    expect_rows: Option<Vec<Value>>,
    /// Each group's id (its best row's), in order.
    #[serde(default)]
    expect_ids: Option<Vec<u64>>,
    /// Each group's score, in order, compared within [`SCORE_TOLERANCE`].
    #[serde(default)]
    expect_scores: Option<Vec<f32>>,
}

/// UPDATE / DELETE `statements` run in order on a fresh copy of the dataset,
/// then the `query` of the flattened [`Case`] is asserted.
#[derive(Deserialize)]
struct DmlCase {
    statements: Vec<String>,
    /// Bindings added to `query_params` for this case's statements.
    #[serde(default)]
    params: HashMap<String, Value>,
    #[serde(flatten)]
    check: Case,
}

/// A case compared on its projected JSON rows (`DISTINCT`, named columns),
/// which carry no point id to compare.
#[derive(Deserialize)]
struct ProjectionCase {
    id: String,
    query: String,
    expect_rows: Vec<Value>,
}

/// Tolerance on `expect_scores`, which the fixture rounds to six decimals.
const SCORE_TOLERANCE: f32 = 1e-5;

/// A GROUP BY / HAVING golden case, asserted via [`Database::execute_aggregate`]
/// rather than [`Database::execute_query`] (issue #1544): `execute_query` only
/// applies GROUP BY when combined with a vector `NEAR` search (diversity
/// grouping); plain SQL aggregation is a separate entry point.
#[derive(Deserialize)]
struct AggregateCase {
    id: String,
    query: String,
    expect_groups: Vec<Value>,
}

/// A MATCH conformance case (issue #1544): one query text, run on both
/// engines with `params`, compared on the `binding` alias of each row. Only
/// where each engine stores the shared topology differs (`documented_divergences`
/// D004).
#[derive(Deserialize)]
struct MatchCase {
    id: String,
    query: String,
    #[serde(default)]
    params: HashMap<String, serde_json::Value>,
    binding: String,
    expect_ids: Vec<u64>,
}

/// A graph edge used to build the `people` MATCH dataset (issue #1544). Not
/// part of the JSON fixture (which stays engine-agnostic for MATCH data) —
/// defined here alongside the fixed topology shared with the WASM harness.
struct FixtureEdge {
    id: u64,
    src: u64,
    dst: u64,
    label: &'static str,
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/velesql_executor_cases.json")
}

fn load_fixture() -> Fixture {
    let content = std::fs::read_to_string(fixture_path()).expect("read executor fixture");
    serde_json::from_str(&content).expect("parse executor fixture")
}

fn open_loaded_db(ds: &Dataset) -> (TempDir, Database) {
    let dir = TempDir::new().expect("tempdir");
    let db = Database::open(dir.path()).expect("open db");
    let metric = ds.metric.parse().unwrap_or(DistanceMetric::Cosine);
    db.create_collection(&ds.collection, ds.dimension, metric)
        .expect("create dataset collection");
    let collection = db
        .get_vector_collection(&ds.collection)
        .expect("get dataset collection");
    let points: Vec<Point> = ds
        .points
        .iter()
        .map(|p| Point::new(p.id, p.vector.clone(), Some(p.payload.clone())))
        .collect();
    collection.upsert(points).expect("upsert dataset");
    (dir, db)
}

fn run_query(
    db: &Database,
    id: &str,
    sql: &str,
    params: &HashMap<String, Value>,
) -> Vec<velesdb_core::SearchResult> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("case {id} failed to parse: {e}"));
    db.execute_query(&query, params)
        .unwrap_or_else(|e| panic!("case {id} failed to execute: {e}"))
}

fn assert_case(db: &Database, case: &Case, params: &HashMap<String, Value>) {
    let results = run_query(db, &case.id, &case.query, params);
    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert_eq!(
        ids, case.expect_ids,
        "executor conformance mismatch for case {}: query={:?}",
        case.id, case.query
    );
    if let Some(expected) = &case.expect_scores {
        let scores: Vec<f32> = results.iter().map(|r| r.score).collect();
        assert_scores(&case.id, &scores, expected);
    }
}

fn assert_scores(id: &str, scores: &[f32], expected: &[f32]) {
    assert_eq!(scores.len(), expected.len(), "case {id}: score count");
    for (got, want) in scores.iter().zip(expected) {
        assert!(
            (got - want).abs() <= SCORE_TOLERANCE,
            "case {id}: scores {scores:?}, expected {expected:?}"
        );
    }
}

fn assert_cases(db: &Database, cases: &[Case]) {
    assert_cases_with(db, cases, &HashMap::new());
}

fn assert_cases_with(db: &Database, cases: &[Case], params: &HashMap<String, Value>) {
    for case in cases {
        assert_case(db, case, params);
    }
}

#[test]
fn test_velesql_executor_conformance_fixture_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db(&fixture.dataset);
    assert_cases(&db, &fixture.cases);
}

/// NEAR ranking, hybrid NEAR + metadata and `similarity()` thresholds: ids in
/// order and each row's similarity score.
#[test]
fn test_velesql_executor_conformance_near_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases_with(&db, &fixture.near_cases, &fixture.query_params);
}

/// A `vector NEAR` in a MATCH `WHERE` ranks the rows: ids in order and each
/// row's score, on a similarity metric and on a distance metric.
#[test]
fn test_velesql_executor_conformance_match_near_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert!(!fixture.match_near_cases.is_empty());
    for case in &fixture.match_near_cases {
        let mut params = fixture.query_params.clone();
        params.extend(case.params.clone());
        assert_case(&db, &case.check, &params);
    }
}

/// `NEAR_FUSED` with each strategy core accepts: ids in order and fused scores.
#[test]
fn test_velesql_executor_conformance_fusion_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases_with(&db, &fixture.fusion_cases, &fixture.query_params);
}

/// Queries core refuses; the WASM executor must refuse the same ones.
#[test]
fn test_velesql_executor_conformance_rejected_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db(&fixture.dataset);
    for case in &fixture.rejected_cases {
        let mut params = fixture.query_params.clone();
        params.extend(case.params.clone());
        let outcome = Parser::parse(&case.query)
            .map_err(|e| e.to_string())
            .and_then(|q| db.execute_query(&q, &params).map_err(|e| e.to_string()));
        let err = outcome.expect_err(&format!(
            "rejected case {} was accepted: query={:?}",
            case.id, case.query
        ));
        assert!(
            err.contains(&format!("[{}]", case.expected_code)),
            "rejected case {} refused without {}: {err}",
            case.id,
            case.expected_code
        );
    }
}

/// Where a NULL or missing ORDER BY key lands: after every value in ASC,
/// before every value in DESC, in both engines.
#[test]
fn test_velesql_executor_conformance_null_order_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases_with(&db, &fixture.null_order_cases, &fixture.query_params);
}

/// Numbers compare by exact value in WHERE and ORDER BY, in both engines.
#[test]
fn test_velesql_executor_conformance_number_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases_with(&db, &fixture.number_cases, &fixture.query_params);
}

/// The number cases hold on every physical path core may take: a scan, a
/// secondary index on `x`, and the columnar payload mirror a scan debt
/// builds. 300 more rows (`x = 5.5`, ids from 1000) give the mirror rows to
/// build from; the cases' own rows come first under `ORDER BY id`, and the
/// filler rows are left out of the comparison.
#[test]
fn test_velesql_executor_conformance_number_cases_hold_on_every_path() {
    let fixture = load_fixture();
    let nums = fixture
        .extra_collections
        .iter()
        .find(|c| c.collection == "nums")
        .expect("test: the nums collection");
    for path in ["scan", "secondary index", "payload mirror"] {
        let (_dir, db) = open_loaded_db_multi(&fixture.dataset, std::slice::from_ref(nums));
        let filler: Vec<Point> = (1000..1300)
            .map(|id| Point::new(id, vec![1.0, 0.0], Some(serde_json::json!({ "x": 5.5 }))))
            .collect();
        db.get_vector_collection("nums")
            .expect("test: nums")
            .upsert(filler)
            .expect("test: filler");
        let setup: &[&str] = match path {
            "secondary index" => &["CREATE INDEX ON nums (x)"],
            "payload mirror" => &["SELECT * FROM nums WHERE x = 7.25 LIMIT 5000"; 3],
            _ => &[],
        };
        for sql in setup {
            let query = Parser::parse(sql).expect("test: parse setup");
            db.execute_query(&query, &HashMap::new())
                .expect("test: run setup");
        }
        for case in &fixture.number_cases {
            let query = Parser::parse(&case.query)
                .unwrap_or_else(|e| panic!("case {} failed to parse: {e}", case.id));
            let ids: Vec<u64> = db
                .execute_query(&query, &fixture.query_params)
                .unwrap_or_else(|e| panic!("case {} failed to execute: {e}", case.id))
                .iter()
                .map(|r| r.point.id)
                .filter(|id| *id < 1000)
                .collect();
            assert_eq!(
                ids, case.expect_ids,
                "number case {} through the {path}: query={:?}",
                case.id, case.query
            );
        }
    }
}

/// Vector GROUP BY: ORDER BY sorts the groups (by score, by a SELECT
/// aggregate), and both engines agree on the order.
#[test]
fn test_velesql_executor_conformance_vector_group_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    for case in &fixture.vector_group_cases {
        let query = Parser::parse(&case.query)
            .unwrap_or_else(|e| panic!("case {} failed to parse: {e}", case.id));
        let results = db
            .execute_query(&query, &fixture.query_params)
            .unwrap_or_else(|e| panic!("case {} failed to execute: {e}", case.id));
        let rows: Vec<Value> = results
            .iter()
            .map(|r| r.point.payload.clone().unwrap_or(Value::Null))
            .collect();
        let order: Vec<Value> = rows
            .iter()
            .map(|row| row.get(&case.group_column).cloned().unwrap_or(Value::Null))
            .collect();
        let context = format!("case {}: query={:?}", case.id, case.query);
        assert_eq!(order, case.expect_order, "vector GROUP BY order, {context}");
        if let Some(expected) = &case.expect_rows {
            assert_eq!(&rows, expected, "vector GROUP BY rows, {context}");
        }
        if let Some(expected) = &case.expect_ids {
            let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
            assert_eq!(&ids, expected, "vector GROUP BY ids, {context}");
        }
        if let Some(expected) = &case.expect_scores {
            let scores: Vec<f32> = results.iter().map(|r| r.score).collect();
            assert_scores_close(&scores, expected, &context);
        }
    }
}

/// Asserts `got` matches `expected` element-wise within [`SCORE_TOLERANCE`].
fn assert_scores_close(got: &[f32], expected: &[f32], context: &str) {
    assert_eq!(got.len(), expected.len(), "score count, {context}");
    for (g, e) in got.iter().zip(expected) {
        assert!(
            (g - e).abs() <= SCORE_TOLERANCE,
            "scores {got:?}, expected {expected:?}, {context}"
        );
    }
}

/// UPDATE / DELETE: each case mutates its own fresh copy of the dataset.
#[test]
fn test_velesql_executor_conformance_dml_cases() {
    let fixture = load_fixture();
    for case in &fixture.dml_cases {
        let (_dir, db) = open_loaded_db(&fixture.dataset);
        let mut params = fixture.query_params.clone();
        params.extend(case.params.clone());
        for statement in &case.statements {
            run_query(&db, &case.check.id, statement, &params);
        }
        assert_case(&db, &case.check, &fixture.query_params);
    }
}

/// DISTINCT and named-column projection, compared on the rows core's
/// `project_query_results` builds from the result set — what the CLI prints.
#[test]
fn test_velesql_executor_conformance_projection_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    for case in &fixture.projection_cases {
        let query = Parser::parse(&case.query)
            .unwrap_or_else(|e| panic!("case {} failed to parse: {e}", case.id));
        let results = db
            .execute_query(&query, &fixture.query_params)
            .unwrap_or_else(|e| panic!("case {} failed to execute: {e}", case.id));
        let rows = project_query_results(&results, &query);
        assert_eq!(
            rows, case.expect_rows,
            "projection conformance mismatch for case {}: query={:?}",
            case.id, case.query
        );
    }
}

/// Regression lock for B001 (scalar `ORDER BY` + `LIMIT`): formerly LIMIT was
/// applied before the sort; fixed in the executor so the bounded result now
/// equals the unbounded path truncated to k (`KNOWN_LIMITATIONS` #9).
#[test]
fn test_velesql_executor_known_bugs() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db(&fixture.dataset);
    assert_cases(&db, &fixture.known_bugs);
}

/// Loads the primary `dataset` plus every `extra_collections` entry into one
/// `Database`, for JOIN cases that span more than one collection (issue #1544).
fn open_loaded_db_multi(ds: &Dataset, extra: &[Dataset]) -> (TempDir, Database) {
    let (dir, db) = open_loaded_db(ds);
    for extra_ds in extra {
        let metric = extra_ds.metric.parse().unwrap_or(DistanceMetric::Cosine);
        db.create_collection(&extra_ds.collection, extra_ds.dimension, metric)
            .unwrap_or_else(|e| panic!("create extra collection {}: {e}", extra_ds.collection));
        let collection = db
            .get_vector_collection(&extra_ds.collection)
            .unwrap_or_else(|| panic!("get extra collection {}", extra_ds.collection));
        let points: Vec<Point> = extra_ds
            .points
            .iter()
            .map(|p| Point::new(p.id, p.vector.clone(), Some(p.payload.clone())))
            .collect();
        collection
            .upsert(points)
            .unwrap_or_else(|e| panic!("upsert extra collection {}: {e}", extra_ds.collection));
    }
    (dir, db)
}

/// JOIN (ON and USING) conformance against `velesdb-core` (issue #1544).
///
/// Uses the primary `dataset` (`docs`) plus every `extra_collections` entry
/// (`customers`/`orders` for ON, `customers_u`/`orders_u` for USING) so the
/// JOIN target collections exist alongside the base dataset. Reuses
/// `assert_cases`/`Database::execute_query` exactly like the plain SELECT
/// cases — JOIN resolution happens transparently inside `execute_query`.
#[test]
fn test_velesql_executor_conformance_join_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases(&db, &fixture.join_cases);
}

/// GROUP BY / HAVING conformance against `velesdb-core` (issue #1544).
///
/// Routed through [`Database::execute_aggregate`] (not `execute_query` — see
/// [`AggregateCase`]'s doc comment for why), and compared as JSON values
/// rather than point ids since a GROUP BY row is an aggregated group, not a
/// single point. Every case's query carries an explicit `ORDER BY` on the
/// group-by column(s) so the result order is deterministic (grouping itself
/// iterates a `HashMap` with no inherent order).
#[test]
fn test_velesql_executor_conformance_aggregate_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    let params = HashMap::new();
    for case in &fixture.aggregate_cases {
        let query = Parser::parse(&case.query)
            .unwrap_or_else(|e| panic!("aggregate case {} failed to parse: {e}", case.id));
        let result = db
            .execute_aggregate(&query, &params)
            .unwrap_or_else(|e| panic!("aggregate case {} failed to execute: {e}", case.id));
        let groups = result
            .as_array()
            .unwrap_or_else(|| panic!("aggregate case {} did not return an array", case.id));
        assert_eq!(
            groups, &case.expect_groups,
            "aggregate conformance mismatch for case {}: query={:?}",
            case.id, case.query
        );
    }
}

/// UNION / INTERSECT / EXCEPT conformance against `velesdb-core`: ids in
/// order (and scores where pinned). The order is part of the contract since
/// `velesql::execute_compound` defines it — the window's ORDER BY, else score
/// in the metric's direction with ties in the order met (D003, resolved).
#[test]
fn test_velesql_executor_conformance_setops_cases() {
    let fixture = load_fixture();
    let (_dir, db) = open_loaded_db_multi(&fixture.dataset, &fixture.extra_collections);
    assert_cases_with(&db, &fixture.setops_cases, &fixture.query_params);
}

/// Fixed graph topology shared by the core and WASM MATCH conformance tests
/// (issue #1544): a 4-node chain `1 -[:KNOWS]-> 2 -[:KNOWS]-> 3 -[:KNOWS]-> 4`.
/// Node ids and edges are identical on both sides; only the setup mechanism
/// and query text differ (see `documented_divergences` D004 in the fixture).
fn match_chain_edges() -> Vec<FixtureEdge> {
    vec![
        FixtureEdge {
            id: 100,
            src: 1,
            dst: 2,
            label: "KNOWS",
        },
        FixtureEdge {
            id: 101,
            src: 2,
            dst: 3,
            label: "KNOWS",
        },
        FixtureEdge {
            id: 102,
            src: 3,
            dst: 4,
            label: "KNOWS",
        },
    ]
}

/// MATCH (1- and 2-hop) conformance against `velesdb-core` (issue #1544).
///
/// Core treats vector-collection points as graph nodes: builds a `people`
/// collection with a `_labels` payload field, wires up the chain topology via
/// `Collection::add_edge`, and runs each case's shared `query` with its
/// `params` through `Database::execute_query`, as the WASM harness runs it.
#[test]
fn test_velesql_executor_conformance_match_cases() {
    let fixture = load_fixture();
    let dir = TempDir::new().expect("tempdir");
    let db = Database::open(dir.path()).expect("open db");
    db.create_collection("people", 4, DistanceMetric::Cosine)
        .expect("create people collection");
    let people = db
        .get_vector_collection("people")
        .expect("get people collection");
    let names = ["Ann", "Bo", "Cy", "Di"];
    let points: Vec<Point> = names
        .iter()
        .enumerate()
        .map(|(idx, name)| {
            let id = idx as u64 + 1;
            let mut vector = vec![0.0; 4];
            vector[idx] = 1.0;
            Point::new(
                id,
                vector,
                Some(serde_json::json!({ "_labels": ["Person"], "name": name })),
            )
        })
        .collect();
    people.upsert(points).expect("upsert people");
    for edge in match_chain_edges() {
        people
            .add_edge(GraphEdge::new(edge.id, edge.src, edge.dst, edge.label).expect("build edge"))
            .unwrap_or_else(|e| panic!("add edge {}: {e}", edge.id));
    }

    for case in &fixture.match_cases {
        let query = Parser::parse(&case.query)
            .unwrap_or_else(|e| panic!("match case {} failed to parse: {e}", case.id));
        let results = db
            .execute_query(&query, &case.params)
            .unwrap_or_else(|e| panic!("match case {} failed to execute: {e}", case.id));
        let ids: Vec<u64> = results
            .iter()
            .map(|r| {
                r.point
                    .payload
                    .as_ref()
                    .and_then(|p| p["_bindings"][&case.binding].as_u64())
                    .unwrap_or_else(|| {
                        panic!("match case {}: row missing {}", case.id, case.binding)
                    })
            })
            .collect();
        assert_eq!(
            ids, case.expect_ids,
            "match conformance mismatch for case {}: query={:?}",
            case.id, case.query
        );
    }
}
