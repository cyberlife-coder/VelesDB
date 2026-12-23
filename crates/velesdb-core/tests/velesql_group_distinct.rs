#![cfg(feature = "persistence")]
//! `SELECT DISTINCT` with a `GROUP BY` drops the groups whose selected fields
//! are equal: after HAVING, before the window functions, ORDER BY and LIMIT.
//! The oracle is the same statement without the DISTINCT, its groups
//! deduplicated here.

use std::collections::HashMap;

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: temporary directory");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "sides"] {
        db.create_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        // Teams 0..6 hold 3, 2, 2, 2, 2 and 1 rows; x is 1 or 1.0 or 2.
        let points = [0, 1, 2, 3, 4, 5, 0, 1, 2, 3, 4, 0]
            .into_iter()
            .zip(1_u64..)
            .map(|(team, id)| {
                let x = [json!(1), json!(1.0), json!(2)][team % 3].clone();
                Point::new(id, vec![1.0, 0.0], Some(json!({"team": team, "x": x})))
            });
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert(points.collect::<Vec<_>>())
            .expect("test: upsert");
    }
    (dir, db)
}

fn groups(db: &Database, sql: &str) -> Vec<Value> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let rows = db.execute_aggregate(&query, &HashMap::new());
    let rows = rows.unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows.as_array().expect("test: groups").clone()
}

/// `rows` without those whose `selected` fields, as numbers, came before.
fn distinct(rows: Vec<Value>, selected: &[&str]) -> Vec<Value> {
    let mut seen: Vec<Vec<Option<f64>>> = Vec::new();
    let mut kept = Vec::new();
    for row in rows {
        let key: Vec<_> = selected.iter().map(|name| row[*name].as_f64()).collect();
        if !seen.contains(&key) {
            seen.push(key);
            kept.push(row);
        }
    }
    kept
}

#[test]
fn distinct_applies_to_the_groups_of_a_table_and_of_a_join() {
    let (_dir, db) = fixture();
    let joins = ["docs AS d", "docs AS d JOIN sides AS s ON d.team = s.team"];
    for from in joins {
        for (columns, selected, tail) in [
            ("COUNT(*) AS n", &["n"][..], "GROUP BY d.team"),
            ("COUNT(*)", &["count"], "GROUP BY d.team"),
            ("MAX(d.x) AS m", &["m"], "GROUP BY d.team"),
            ("d.x, COUNT(*) AS n", &["d.x", "n"], "GROUP BY d.x, d.team"),
            ("d.x", &["d.x"], "GROUP BY d.x, d.team"),
            (
                "COUNT(*) AS n",
                &["n"],
                "GROUP BY d.team HAVING MAX(d.x) < 2",
            ),
            ("d.team, COUNT(*) AS n", &["d.team", "n"], "GROUP BY d.team"),
            // No group outputs `d.id`: it is NULL in all of them.
            ("d.id, COUNT(*) AS n", &["n"], "GROUP BY d.team"),
        ] {
            let all = groups(&db, &format!("SELECT {columns} FROM {from} {tail}"));
            let expected = distinct(all.clone(), selected);
            let sql = format!("SELECT DISTINCT {columns} FROM {from} {tail}");
            assert_eq!(groups(&db, &sql), expected, "{sql}");
            if selected == ["n"] {
                assert!(expected.len() < all.len(), "{sql}");
                // The window counts the distinct groups.
                let sql = format!("{sql} ORDER BY n DESC LIMIT 1 OFFSET 1");
                let mut sorted = expected;
                sorted.sort_by_key(|row| std::cmp::Reverse(row["n"].as_u64()));
                let page: Vec<_> = sorted.into_iter().skip(1).take(1).collect();
                assert_eq!(groups(&db, &sql), page, "{sql}");
            }
        }
    }
}

/// Without a GROUP BY there is one row to deduplicate, over every joined row.
#[test]
fn distinct_drops_no_row_an_aggregate_over_a_join_reads() {
    let (_dir, db) = fixture();
    let count = |distinct: &str| {
        let sql = format!(
            "SELECT {distinct}COUNT(*) AS n FROM docs AS d JOIN sides AS s ON d.team = s.team"
        );
        let query = Parser::parse(&sql).expect("test: parse");
        db.execute_aggregate(&query, &HashMap::new())
            .expect("test: aggregate")
    };
    assert_eq!(count(""), json!({"n": 26}));
    assert_eq!(count("DISTINCT "), json!({"n": 26}));
}

#[test]
fn a_window_function_ranks_the_distinct_groups() {
    let (_dir, db) = fixture();
    let sql = "SELECT DISTINCT COUNT(*) AS n, ROW_NUMBER() OVER (ORDER BY n DESC) AS r \
               FROM docs GROUP BY team ORDER BY r";
    let ranks: Vec<_> = groups(&db, sql)
        .iter()
        .map(|row| (row["n"].as_u64(), row["r"].as_u64()))
        .collect();
    assert_eq!(
        ranks,
        [(Some(3), Some(1)), (Some(2), Some(2)), (Some(1), Some(3))]
    );
}
