#![cfg(feature = "persistence")]
//! A predicate that tests whether a row is one of a set — a text `MATCH`, the
//! hits of its query; a graph pattern, the nodes it starts at — is true or
//! false on a joined row, never UNKNOWN: a side an outer JOIN found no row for
//! is in no set. So `NOT` keeps that row whatever the sets hold.
//!
//! The oracle is the JOIN without its WHERE, each row judged here by the ids
//! its sides carry.

use std::collections::HashMap;

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

/// A row of a side: id, join key, text.
type Row = (u64, u64, &'static str);

/// The rows of each side. A point of `d` and one of `c`
/// that share an id share no key, so an unmatched row's id names another row.
const ROWS: [(&str, &[Row]); 3] = [
    (
        "c",
        &[(1, 1, "lunch menu"), (2, 2, "merger"), (3, 3, "lunch plum")],
    ),
    (
        "d",
        &[
            (1, 3, "kiwi plum"),
            (2, 7, "kiwi plum"),
            (3, 1, "plum"),
            (9, 9, "fig"),
        ],
    ),
    ("e", &[(1, 9, "fig"), (2, 3, "kiwi"), (9, 8, "fig")]),
];

/// The nodes of `c` with an edge, all to node 3.
const SOURCES: [u64; 2] = [1, 2];

fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, rows) in ROWS {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: registered");
        let points = rows.iter().map(|&(id, k, body)| {
            Point::new(id, vec![1.0, 0.0], Some(json!({ "k": k, "body": body })))
        });
        collection.upsert(points).expect("test: rows");
    }
    let c = db.get_vector_collection("c").expect("test: c");
    for source in SOURCES {
        let edge = GraphEdge::new(100 + source, source, 3, "R").expect("test: edge");
        c.add_edge(edge).expect("test: add edge");
    }
    (dir, db)
}

/// Whether `id` names a row of `table` whose text holds `word`.
fn hit(table: &str, id: Option<u64>, word: &str) -> bool {
    let (_, rows) = ROWS.iter().find(|(name, _)| *name == table).expect("test");
    let mut held = rows.iter().filter(|(row, _, _)| Some(*row) == id);
    held.any(|(_, _, body)| body.split(' ').any(|token| token == word))
}

/// What a WHERE says of a joined row, from the ids of its sides `c` and `d`.
type Judge = fn(Option<u64>, Option<u64>) -> bool;

const PREDICATES: [(&str, Judge); 15] = [
    // One word searched on both sides: each side has hits of its own.
    (
        "NOT (c.body MATCH 'plum' AND d.body MATCH 'plum')",
        |c, d| !(hit("c", c, "plum") && hit("d", d, "plum")),
    ),
    (
        "NOT (c.body MATCH 'plum') OR d.body MATCH 'plum'",
        |c, d| !hit("c", c, "plum") || hit("d", d, "plum"),
    ),
    ("NOT (c.body MATCH 'merger')", |c, _| !hit("c", c, "merger")),
    ("NOT (c.body MATCH 'lunch')", |c, _| !hit("c", c, "lunch")),
    ("NOT (c.body MATCH 'nowhere')", |_, _| true),
    ("NOT (d.body MATCH 'kiwi')", |_, d| !hit("d", d, "kiwi")),
    ("NOT (d.body MATCH 'nowhere')", |_, _| true),
    ("c.body MATCH 'lunch' OR d.k = 9", |c, d| {
        hit("c", c, "lunch") || d == Some(9)
    }),
    (
        "NOT (c.body MATCH 'merger' OR d.body MATCH 'fig')",
        |c, d| !(hit("c", c, "merger") || hit("d", d, "fig")),
    ),
    (
        "NOT (c.body MATCH 'merger' AND d.body MATCH 'fig')",
        |c, d| !(hit("c", c, "merger") && hit("d", d, "fig")),
    ),
    ("d.body MATCH 'plum'", |_, d| hit("d", d, "plum")),
    ("MATCH (c)-[:R]->(x)", |c, _| {
        c.is_some_and(|c| SOURCES.contains(&c))
    }),
    ("NOT MATCH (c)-[:R]->(x)", |c, _| {
        !c.is_some_and(|c| SOURCES.contains(&c))
    }),
    ("NOT MATCH (c)-[:S]->(x)", |_, _| true),
    ("MATCH (c)-[:R]->(x) OR d.body MATCH 'fig'", |c, d| {
        c.is_some_and(|c| SOURCES.contains(&c)) || hit("d", d, "fig")
    }),
];

fn joins() -> Vec<String> {
    let of_kind = |kind| {
        [
            format!("c {kind} JOIN d ON c.k = d.k"),
            format!("d {kind} JOIN c ON d.k = c.k"),
            format!("c {kind} JOIN d ON c.k = d.k RIGHT JOIN e ON d.k = e.k"),
            format!("c JOIN d ON c.k = d.k {kind} JOIN e ON c.k = e.k"),
        ]
    };
    ["INNER", "LEFT", "RIGHT", "FULL"]
        .into_iter()
        .flat_map(of_kind)
        .collect()
}

/// The payloads of the joined rows `sql` answers, in its order.
fn rows(db: &Database, sql: &str) -> Vec<Value> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let rows = db.execute_query(&query, &HashMap::new());
    let rows = rows.unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let payload = |row: velesdb_core::SearchResult| row.point.payload.unwrap_or_default();
    rows.into_iter().map(payload).collect()
}

/// The rows as a multiset: a `MATCH` the WHERE requires of the FROM side ranks
/// them, any other leaves them in the JOIN's order.
fn sorted(rows: &[Value]) -> Vec<String> {
    let mut rows: Vec<String> = rows.iter().map(ToString::to_string).collect();
    rows.sort_unstable();
    rows
}

#[test]
fn a_set_predicate_on_a_joined_row_is_true_or_false() {
    let (_dir, db) = fixture();
    let mut missing_sides = 0;
    let mut wrong = Vec::new();
    for from in joins() {
        let joined = rows(&db, &format!("SELECT * FROM {from} LIMIT 100"));
        for (condition, holds) in PREDICATES {
            // A graph pattern tests the FROM side's own graph.
            if condition.contains("MATCH (c)") && !from.starts_with('c') {
                continue;
            }
            let side = |row: &Value, side: &str| row[side]["id"].as_u64();
            let judged = |row: &&Value| holds(side(row, "c"), side(row, "d"));
            let expected: Vec<Value> = joined.iter().filter(judged).cloned().collect();
            missing_sides += expected
                .iter()
                .filter(|row| side(row, "c").is_none())
                .count();
            let sql = format!("SELECT * FROM {from} WHERE {condition} LIMIT 100");
            if sorted(&rows(&db, &sql)) != sorted(&expected) {
                wrong.push(sql);
            }

            let sql = format!("SELECT COUNT(*) AS n FROM {from} WHERE {condition}");
            let query = Parser::parse(&sql).expect("test: parse");
            let counted = db.execute_aggregate(&query, &HashMap::new());
            let counted = counted.unwrap_or_else(|e| panic!("test: {sql}: {e}"));
            if counted != json!({ "n": expected.len() }) {
                wrong.push(sql);
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    assert!(
        missing_sides > 50,
        "the JOINs leave sides out: {missing_sides}"
    );
}

/// Without an alias the FROM side is named by its table, whatever alias a
/// joined side carries: a pattern anchored on that name reads as it does once
/// the name is written as the alias.
#[test]
fn the_from_table_anchors_a_pattern_beside_an_aliased_side() {
    let (_dir, db) = fixture();
    let mut answered = 0;
    for condition in [
        "MATCH (c)-[:R]->(o)",
        "NOT MATCH (c)-[:R]->(o)",
        "MATCH (c)-[:R]->(x) AND MATCH (c)-[:R]->(y)",
        "MATCH (c)-[:R]->(o) OR o.body MATCH 'fig'",
        "vector NEAR [1.0, 0.0] AND MATCH (c)-[:R]->(o)",
    ] {
        for kind in ["INNER", "LEFT", "RIGHT", "FULL"] {
            let read = |from: &str, on: &str| {
                let sql = format!(
                    "SELECT * FROM {from} {kind} JOIN d AS o ON {on} WHERE {condition} LIMIT 100"
                );
                sorted(&rows(&db, &sql))
            };
            // A NEAR under a JOIN that keeps unmatched joined rows is refused.
            if condition.contains("NEAR") && matches!(kind, "RIGHT" | "FULL") {
                continue;
            }
            let bare = read("c", "c.k = o.k");
            assert_eq!(bare, read("c AS c", "c.k = o.k"), "{kind} {condition}");
            answered += bare.len();
        }
    }
    assert!(answered > 10, "the patterns hold for rows: {answered}");
}
