//! An `UPDATE` or a `DELETE` touches the rows a `SELECT` with its `WHERE`
//! reads, however a column is qualified: `docs.x` in `DELETE FROM docs` is the
//! row's `x`, not a field `x` nested under one named `docs`.

#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

/// What qualifies a column: nothing, the table, the table then a field named
/// like it, and two fields.
const QUALIFIERS: [&str; 5] = ["", "docs.", "docs.docs.", "meta.", "zz."];

/// A `WHERE` over the columns `{q}` qualifies.
const CONDITIONS: [&str; 11] = [
    "{q}x IS NULL",
    "{q}x IS NOT NULL",
    "{q}x = 1",
    "{q}x != 1",
    "{q}x IN (1, 7)",
    "{q}x BETWEEN 1 AND 2",
    "{q}name LIKE 'n%'",
    "NOT ({q}x > 1)",
    "{q}x = 7 OR {q}y = 1",
    "{q}x = (SELECT MAX(x) FROM docs)",
    "id < 4 AND {q}y IS NULL",
];

/// A `WHERE` naming ids alone, and beside another predicate.
const BY_ID: [&str; 6] = [
    "{q}id = 3",
    "{q}id IN (2, 3, 99)",
    "{q}id > 3",
    "NOT ({q}id = 3)",
    "{q}id = 3 AND {q}x = 1",
    "{q}id = 1 OR {q}id = 5",
];

fn filled() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let nested = json!({ "x": 7, "y": 1, "id": 3, "name": "n", "docs": { "x": 1, "id": 1 } });
    let rows = [
        json!({ "x": 1, "y": 1, "name": "n1" }),
        json!({ "x": 2, "name": "m", "docs": nested }),
        json!({ "x": 1, "y": 7, "meta": { "x": 1, "docs": { "x": 2 } } }),
        json!({ "y": 1, "docs": { "docs": nested, "x": 2 }, "meta": nested }),
        json!({ "x": 7, "docs": { "y": 1 }, "zz": 1 }),
        json!({}),
    ];
    let points = (1u64..).zip(rows).map(|(id, payload)| {
        let x = f32::from(u8::try_from(id).expect("test: small id"));
        Point::new(id, vec![x, 0.0], Some(payload))
    });
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.upsert(points).expect("test: rows");
    (dir, db)
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let rows = db.execute_query(&query, &HashMap::new());
    rows.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// The rows `docs` holds where `condition` holds, by id.
fn read(db: &Database, condition: &str) -> BTreeMap<u64, Option<Value>> {
    let rows = run(
        db,
        &format!("SELECT * FROM docs WHERE {condition} LIMIT 50"),
    );
    rows.into_iter()
        .map(|row| (row.point.id, row.point.payload))
        .collect()
}

#[test]
fn a_write_touches_the_rows_a_select_with_its_where_reads() {
    let mut read_some = 0;
    let conditions = CONDITIONS.iter().chain(&BY_ID);
    for condition in conditions.flat_map(|w| QUALIFIERS.map(|q| w.replace("{q}", q))) {
        let (_dir, db) = filled();
        let all = read(&db, "id > 0");
        let selected = read(&db, &condition);
        read_some += usize::from(!selected.is_empty() && selected.len() < all.len());

        run(&db, &format!("UPDATE docs SET seen = 1 WHERE {condition}"));
        let updated: Vec<u64> = read(&db, "seen = 1").into_keys().collect();
        let expected: Vec<u64> = selected.keys().copied().collect();
        assert_eq!(updated, expected, "UPDATE WHERE {condition}");

        let (_dir, db) = filled();
        run(&db, &format!("DELETE FROM docs WHERE {condition}"));
        let mut kept = all;
        kept.retain(|id, _| !selected.contains_key(id));
        assert_eq!(read(&db, "id > 0"), kept, "DELETE WHERE {condition}");
    }
    assert!(read_some > 40, "the corpus tells rows apart: {read_some}");
}

/// A `DELETE` naming ids removes them whatever they store, a graph node
/// without a vector or a payload included.
#[test]
fn a_qualified_id_names_a_node_as_a_bare_one_does() {
    for condition in ["id = 2", "kg.id = 2", "id IN (2, 3)", "kg.id IN (2, 3)"] {
        let dir = TempDir::new().expect("test: tempdir");
        let db = Database::open(dir.path()).expect("test: open");
        run(
            &db,
            "CREATE GRAPH COLLECTION kg (dimension = 2, metric = 'cosine') SCHEMALESS",
        );
        for id in 1..=3 {
            run(
                &db,
                &format!("INSERT NODE INTO kg (id = {id}, payload = '{{\"kg\": 1}}')"),
            );
        }
        run(&db, &format!("DELETE FROM kg WHERE {condition}"));
        let left = run(&db, "SELECT * FROM kg LIMIT 50");
        let left: Vec<u64> = left.iter().map(|row| row.point.id).collect();
        let named = condition.contains("IN");
        assert_eq!(
            left,
            if named { vec![1] } else { vec![1, 3] },
            "{condition}"
        );
    }
}

/// The columns a `SET` assigns are the table's own by construction: a dotted
/// one is no column of the grammar, and a quoted one is one name.
#[test]
fn a_set_column_is_one_name() {
    assert!(Parser::parse("UPDATE docs SET docs.x = 9 WHERE id = 1").is_err());
    let (_dir, db) = filled();
    run(&db, "UPDATE docs SET `docs.x` = 9 WHERE docs.id = 1");
    let row = read(&db, "id = 1").remove(&1).flatten();
    let expected = json!({ "x": 1, "y": 1, "name": "n1", "docs.x": 9 });
    assert_eq!(row, Some(expected));
}
