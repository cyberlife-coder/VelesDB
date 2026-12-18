//! Native-target tests for the WASM EXPLAIN plan emitter (backlog #23).
//!
//! Asserts the emitted `operation` vocabulary is a strict subset of core's
//! `PlanStep::rest_operation()` taxonomy and that the REST `ExplainStep` wire
//! keys (`step`, `operation`, `description`, `estimated_rows`) are present.
//! SELECT/MATCH steps now come straight from core's `QueryPlan::to_plan_steps`
//! (R6), compound operands included; the mirrored taxonomy below pins the
//! vocabulary.

use super::*;
use velesdb_core::velesql::Parser;

/// The exact set of `operation` strings core's `PlanStep::rest_operation()`
/// can emit (`{Type}Join` expands per join type).
const CORE_OPERATIONS: &[&str] = &[
    "VectorSearch",
    "FullScan",
    "IndexLookup",
    "Filter",
    "InnerJoin",
    "LeftJoin",
    "RightJoin",
    "FullJoin",
    "GroupBy",
    "Aggregate",
    "Sort",
    "Limit",
    "Offset",
    "MatchTraversal",
    "SetOperation",
];

fn rows_json(db: &DatabaseInner, sql: &str) -> Vec<serde_json::Value> {
    let q = Parser::parse(sql).expect("test: parse");
    explain(db, &q, &Params::new())
        .expect("test: explain")
        .iter()
        .map(|r| serde_json::from_str(r.data_json_ref()).expect("test: row json"))
        .collect()
}

fn assert_operations_in_taxonomy(rows: &[serde_json::Value]) {
    for row in rows {
        let op = row["operation"].as_str().expect("test: operation key");
        assert!(
            CORE_OPERATIONS.contains(&op),
            "operation '{op}' is not in the core rest_operation() taxonomy"
        );
        assert!(row["step"].is_number(), "row must carry a step number");
        assert!(
            row["description"].is_string(),
            "row must carry a description"
        );
    }
}

#[test]
fn select_where_limit_offset_uses_core_vocabulary() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("t").expect("test: create");
    let rows = rows_json(&db, "SELECT * FROM t WHERE x = 1 LIMIT 5 OFFSET 2");
    assert_operations_in_taxonomy(&rows);

    let ops: Vec<&str> = rows
        .iter()
        .map(|r| r["operation"].as_str().unwrap())
        .collect();
    assert_eq!(ops.first(), Some(&"FullScan"));
    assert!(ops.contains(&"Filter"));
    assert!(ops.contains(&"Limit"));
    // OFFSET is folded into the Limit step (mirrors core); no standalone Offset.
    assert!(!ops.contains(&"Offset"));
}

#[test]
fn scan_row_carries_estimated_rows() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("t").expect("test: create");
    let rows = rows_json(&db, "SELECT * FROM t WHERE x = 1 LIMIT 5");
    let scan = &rows[0];
    assert_eq!(scan["operation"], "FullScan");
    assert!(
        scan["estimated_rows"].is_number(),
        "scan row must carry estimated_rows, got: {scan}"
    );
    assert_eq!(scan["estimation_method"], "row count");
}

#[test]
fn near_query_emits_vector_search() {
    let mut db = DatabaseInner::new();
    db.create_collection("v", 4, "cosine")
        .expect("test: create");
    let rows = rows_json(&db, "SELECT * FROM v WHERE vector NEAR $q LIMIT 3");
    assert_eq!(rows[0]["operation"], "VectorSearch");
    assert_operations_in_taxonomy(&rows);
}

#[test]
fn group_by_emits_groupby_and_aggregate() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("t").expect("test: create");
    let rows = rows_json(&db, "SELECT cat, COUNT(*) FROM t GROUP BY cat");
    let ops: Vec<&str> = rows
        .iter()
        .map(|r| r["operation"].as_str().unwrap())
        .collect();
    assert!(ops.contains(&"GroupBy"));
    assert!(ops.contains(&"Aggregate"));
    assert_operations_in_taxonomy(&rows);
}

#[test]
fn join_emits_typed_join_operation() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("orders")
        .expect("test: create");
    db.create_metadata_collection("products")
        .expect("test: create");
    let rows = rows_json(
        &db,
        "SELECT * FROM orders JOIN products ON orders.product_id = products.id",
    );
    let ops: Vec<&str> = rows
        .iter()
        .map(|r| r["operation"].as_str().unwrap())
        .collect();
    assert!(
        ops.contains(&"InnerJoin"),
        "expected InnerJoin, got: {ops:?}"
    );
    assert_operations_in_taxonomy(&rows);
}

#[test]
fn match_query_emits_match_traversal() {
    let db = DatabaseInner::new();
    let rows = rows_json(&db, "MATCH (a:Person) RETURN a LIMIT 5");
    assert_eq!(rows[0]["operation"], "MatchTraversal");
    assert_operations_in_taxonomy(&rows);
}

/// Core's contract: a write has no read plan, and is refused (it never
/// reaches here through the grammar, which admits a read only after
/// `EXPLAIN`).
#[test]
fn a_write_is_refused_by_cores_contract() {
    let db = DatabaseInner::new();
    for sql in [
        "CREATE COLLECTION v (dimension = 4, metric = 'cosine')",
        "INSERT NODE INTO kg (id = 1, payload = '{}')",
        "DELETE FROM docs WHERE id = 1",
    ] {
        let q = Parser::parse(sql).expect("test: parse");
        let err = explain(&db, &q, &Params::new()).expect_err(sql);
        assert!(
            format!("{err:?}").contains("EXPLAIN plans a read"),
            "{sql}: {err:?}"
        );
    }
}

/// Each compound operand is planned by core: its own scan, after the
/// operator that combines it.
#[test]
fn compound_operands_are_planned() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("a").expect("test: a");
    db.create_metadata_collection("b").expect("test: b");
    let rows = rows_json(&db, "SELECT * FROM a UNION SELECT * FROM b WHERE x = 1");
    let set = rows
        .iter()
        .find(|r| r["operation"] == "SetOperation")
        .expect("test: a SetOperation step");
    assert!(
        set["description"]
            .as_str()
            .unwrap()
            .contains("UNION the rows of a SELECT on 'b'"),
        "{set}"
    );
    assert_operations_in_taxonomy(&rows);
}

/// `SELECT EDGES` is a read: planned as a scan of the collection's edges.
#[test]
fn select_edges_is_planned() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("kg").expect("test: kg");
    let rows = rows_json(&db, "SELECT EDGES FROM kg WHERE source = 1 LIMIT 2");
    let ops: Vec<&str> = rows
        .iter()
        .map(|r| r["operation"].as_str().unwrap())
        .collect();
    assert_eq!(ops, ["FullScan", "Filter", "Limit"], "{rows:?}");
}

/// The collection a read names and that does not exist is core's
/// `CollectionNotFound` (`VELES-002`), as the read itself answers: a
/// MATCH's `_collection` or `@collection`, a `SELECT EDGES` collection.
#[test]
fn a_read_naming_a_missing_collection_is_not_found() {
    let mut db = DatabaseInner::new();
    db.create_metadata_collection("kg").expect("test: kg");
    let nowhere = Params::from([("_collection".to_string(), serde_json::json!("nowhere"))]);
    for (sql, params) in [
        ("MATCH (a)-[:R]->(b) RETURN a LIMIT 2", &nowhere),
        (
            "MATCH (a)-[:R]->(b@nowhere) RETURN a LIMIT 2",
            &Params::new(),
        ),
        ("SELECT EDGES FROM nowhere", &Params::new()),
    ] {
        let q = Parser::parse(sql).expect("test: parse");
        let err = explain(&db, &q, params).expect_err(sql);
        assert_eq!(err.code(), Some("VELES-002"), "{sql}: {err:?}");
    }
}
