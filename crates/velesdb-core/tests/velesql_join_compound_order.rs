//! A compound statement whose first operand is a JOIN sorts by the column its
//! `ORDER BY` names: whether the other operand adds no row or a half of them,
//! it returns the rows of the whole JOIN sorted alone, in the same order.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

/// `a` and `b` joined by id, whose `x`, and whose vectors by their distance to
/// [`NEAREST`], sort the rows in opposite orders.
fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, x) in [("a", [1, 3, 2, 4]), ("b", [40, 20, 30, 10])] {
        db.create_vector_collection(name, 2, DistanceMetric::Euclidean)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: registered");
        let rows = (1_u64..).zip(x).map(|(id, x)| {
            let payload = json!({ "x": x, "k": id });
            let place = f32::from(u8::try_from(x).expect("test: small"));
            Point::new(id, vec![place, 0.0], Some(payload))
        });
        collection.upsert(rows).expect("test: rows");
    }
    (dir, db)
}

const NEAREST: [f32; 2] = [0.0, 0.0];

/// The rows of `sql`, as their ids and payloads.
fn rows(db: &Database, sql: &str) -> Result<Vec<(u64, Option<Value>)>, String> {
    let query = Parser::parse(sql).map_err(|e| format!("parse: {e}"))?;
    let params = HashMap::from([("v".to_owned(), json!(NEAREST))]);
    let found = db.execute_query(&query, &params);
    let found = found.map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .map(|row| (row.point.id, row.point.payload))
        .collect())
}

/// The rows `compound` returns under `sort`, when they are not those `alone`
/// does, or when `alone` returns none.
fn differs(db: &Database, alone: &str, compound: &str, sort: &str) -> Option<String> {
    let expected = rows(db, &format!("{alone} {sort}"));
    let sql = format!("{compound} {sort}");
    let found = rows(db, &sql);
    let same = expected == found && expected.as_ref().is_ok_and(|rows| rows.len() == 3);
    (!same).then(|| format!("{sql}\n  alone    {expected:?}\n  compound {found:?}"))
}

const KEYS: [&str; 4] = ["d.x", "o.x", "x", "similarity(d.vector, $v)"];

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
        for (one, other) in [("d.k > 0", "d.k > 100"), ("d.k < 3", "d.k >= 3")] {
            let compound = format!("{first} WHERE {one} UNION ALL {first} WHERE {other}");
            wrong.extend(sorts().filter_map(|sort| differs(&db, &first, &compound, &sort)));
        }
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
        let compound = format!("{first} UNION ALL {none}");
        wrong.extend(sorts().filter_map(|sort| differs(&db, first, &compound, &sort)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
