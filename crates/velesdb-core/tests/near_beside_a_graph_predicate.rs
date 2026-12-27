//! A `NEAR` beside a graph pattern under `OR` or `NOT` returns `LIMIT` rows,
//! or every row the WHERE holds for: rows the pattern refuses, however many
//! rank first, take no place on the page.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

/// The rows nearest the query: more than a one-row page takes as candidates
/// first.
const NEAREST: u64 = 1_500;
/// The rows farthest from it.
const FARTHEST: [u64; 4] = [2_001, 2_002, 2_003, 2_004];

fn row(id: u64, vector: [f32; 2]) -> Point {
    Point {
        id,
        vector: vector.to_vec(),
        payload: Some(json!({ "kind": if id == FARTHEST[3] { "odd" } else { "row" } })),
        sparse_vectors: None,
    }
}

fn offset(id: u64) -> f32 {
    f32::from(u16::try_from(id).expect("test: small id"))
}

/// Every one of the [`NEAREST`] rows cites row 0, and the first two of the
/// [`FARTHEST`] name it.
fn docs() -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let mut rows: Vec<Point> = (1..=NEAREST).map(|id| row(id, [offset(id), 0.0])).collect();
    rows.extend(FARTHEST.map(|id| row(id, [0.0, 10.0 * offset(id)])));
    docs.upsert(rows).expect("test: rows");
    let edge = |id: u64, label: &str| {
        let edge = GraphEdge::new(id, id, 1, label).expect("test: edge");
        docs.add_edge(edge).expect("test: add edge");
    };
    (1..=NEAREST).for_each(|id| edge(id, "CITES"));
    FARTHEST[..2].iter().for_each(|&id| edge(id, "NAMES"));
    (dir, db)
}

fn ids(db: &Database, condition: &str, page: &str) -> Vec<u64> {
    let sql = format!("SELECT * FROM docs AS d WHERE vector NEAR $v AND {condition} {page}");
    let params = HashMap::from([("v".to_owned(), json!([0.0, 0.0]))]);
    let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    let rows = db.execute_query(&query, &params);
    let rows = rows.unwrap_or_else(|e| panic!("execute {sql}: {e}"));
    rows.into_iter().map(|row| row.point.id).collect()
}

/// The conditions, each with the rows it holds for, nearest first.
const CONDITIONS: [(&str, &[u64]); 4] = [
    ("NOT MATCH (d)-[:CITES]->(t)", &FARTHEST),
    (
        "(kind = 'odd' OR MATCH (d)-[:NAMES]->(t))",
        &[FARTHEST[0], FARTHEST[1], FARTHEST[3]],
    ),
    (
        "kind = 'row' AND NOT MATCH (d)-[:CITES]->(t)",
        &[FARTHEST[0], FARTHEST[1], FARTHEST[2]],
    ),
    (
        "MATCH (d)-[:NAMES]->(t) AND NOT MATCH (d)-[:CITES]->(t)",
        &[FARTHEST[0], FARTHEST[1]],
    ),
];

#[test]
fn every_row_the_where_holds_for_is_returned() {
    let (_dir, db) = docs();
    for (condition, held) in CONDITIONS {
        assert_eq!(ids(&db, condition, "LIMIT 10"), held, "{condition}");
        assert_eq!(ids(&db, condition, "LIMIT 1"), held[..1], "{condition}");
    }
}

/// The pages of one statement hold each of its rows once.
#[test]
fn its_pages_neither_repeat_nor_skip_a_row() {
    let (_dir, db) = docs();
    for (condition, held) in CONDITIONS {
        let pages: Vec<u64> = (0..held.len())
            .flat_map(|offset| ids(&db, condition, &format!("LIMIT 1 OFFSET {offset}")))
            .collect();
        assert_eq!(pages, held, "{condition}");
    }
}
