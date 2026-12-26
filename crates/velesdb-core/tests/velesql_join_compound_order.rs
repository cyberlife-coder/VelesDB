//! A compound statement whose first operand is a JOIN sorts by the column its
//! `ORDER BY` names: with an operand that adds no row, it returns the rows of
//! that JOIN sorted alone, in the same order.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

/// `a` and `b` joined by id, whose `x` sort the rows in opposite orders.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, x) in [("a", [1, 3, 2, 4]), ("b", [40, 20, 30, 10])] {
        db.create_vector_collection(name, 2, DistanceMetric::Euclidean)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: registered");
        let rows = (1_u64..).zip(x).map(|(id, x)| {
            let payload = json!({ "x": x, "k": id });
            Point::new(id, vec![1.0, 0.0], Some(payload))
        });
        collection.upsert(rows).expect("test: rows");
    }
    (dir, db)
}

/// The rows of `sql`, as their ids and payloads.
fn rows(db: &Database, sql: &str) -> Result<Vec<(u64, Option<Value>)>, String> {
    let query = Parser::parse(sql).map_err(|e| format!("parse: {e}"))?;
    let found = db.execute_query(&query, &HashMap::new());
    let found = found.map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .map(|row| (row.point.id, row.point.payload))
        .collect())
}

/// The rows a compound of `first` and an operand that adds none returns under
/// `sort`, when they are not those `first` returns alone.
fn differs(db: &Database, first: &str, none: &str, sort: &str) -> Option<String> {
    let alone = rows(db, &format!("{first} {sort}"));
    let sql = format!("{first} UNION ALL {none} {sort}");
    let compound = rows(db, &sql);
    (alone != compound).then(|| format!("{sql}\n  alone    {alone:?}\n  compound {compound:?}"))
}

const KEYS: [&str; 5] = ["d.x", "o.x", "x", "mine", "theirs"];

/// Each of [`KEYS`], both ways, over a page shorter than the rows.
fn sorts() -> impl Iterator<Item = String> {
    KEYS.into_iter().flat_map(|key| {
        ["ASC", "DESC"].map(|direction| format!("ORDER BY {key} {direction} LIMIT 3"))
    })
}

#[test]
fn a_compound_sorts_a_joins_rows_by_the_side_its_order_by_names() {
    let (_dir, db) = fixture();
    let mut wrong = Vec::new();
    for columns in [
        "*",
        "d.x, o.x, k",
        "d.x, o.x",
        "d.x AS mine, o.x AS theirs",
        "o.x, d.x",
        "d.x",
        "o.x",
    ] {
        let first = format!("SELECT {columns} FROM a d JOIN b o USING (id)");
        let none = format!("{first} WHERE d.x > 100");
        wrong.extend(sorts().filter_map(|sort| differs(&db, &first, &none, &sort)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn so_it_does_when_the_other_operand_is_one_table() {
    let (_dir, db) = fixture();
    let mut wrong = Vec::new();
    for (first, none) in [
        (
            "SELECT d.x, o.x FROM a d JOIN b o USING (id)",
            "SELECT x, k FROM b WHERE x > 100",
        ),
        (
            "SELECT d.x AS mine, o.x AS theirs FROM a d JOIN b o USING (id)",
            "SELECT k, x FROM b WHERE x > 100",
        ),
    ] {
        wrong.extend(sorts().filter_map(|sort| differs(&db, first, none, &sort)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
