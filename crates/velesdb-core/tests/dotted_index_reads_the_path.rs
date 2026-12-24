//! An index on a dotted field (`meta.x`) holds the value the `WHERE` reads,
//! the one at that path: every statement answers the same rows with the same
//! scores with the index and without it, whatever a payload stores under the
//! literal key `meta.x`, after writes, an expiry and a reopen.

#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point};

/// The nested value, the literal key beside it, or neither.
fn payload(id: u64) -> Value {
    let body = ["red", "red blue", "green"][usize::try_from(id % 3).unwrap()];
    let mut payload = json!({"body": body, "k": id % 2, "meta": {"x": id * 7 % 5}});
    match id % 6 {
        1 => payload["meta.x"] = json!(id * 7 % 5 + 1),
        2 => payload["meta"] = json!({"x": null}),
        3 => {
            payload["meta.x"] = json!(1);
            payload["meta"] = json!({"y": 1});
        }
        4 => payload["meta"] = json!("scalar"),
        _ => {}
    }
    payload
}

fn point(id: u64, payload: Value) -> Point {
    let angle = f32::from(u16::try_from(id).unwrap()) * 0.13;
    let mut point = Point::new(id, vec![angle.cos(), angle.sin()], Some(payload));
    let sparse = SparseVector::new(vec![(1, angle + 0.1)]);
    point.sparse_vectors = Some(BTreeMap::from([(String::new(), sparse)]));
    point
}

fn run(db: &Database, sql: &str) -> Vec<(u64, f32)> {
    let params = HashMap::from([
        ("v".to_string(), json!([1.0, 0.0])),
        ("w".to_string(), json!([0.0, 1.0])),
        ("s".to_string(), json!({"1": 1.0})),
    ]);
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let rows = db
        .execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows.iter().map(|row| (row.point.id, row.score)).collect()
}

/// `plain`, and `indexed`: the same rows with an index on `meta.x`.
fn fixture(dir: &TempDir) -> Database {
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["plain", "indexed"] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: get");
        // Half the rows fill the index as it is created, half as written.
        let write = |ids: std::ops::RangeInclusive<u64>| {
            let points: Vec<Point> = ids.map(|id| point(id, payload(id))).collect();
            collection.upsert(points).expect("test: upsert");
        };
        write(1..=6);
        if name == "indexed" {
            collection.create_index("meta.x").expect("test: index");
        }
        write(7..=12);
        for from in [1, 2, 5, 6, 7, 11] {
            let edge = GraphEdge::new(from, from, 12, "R").expect("test: edge");
            collection.add_edge(edge).expect("test: add edge");
        }
    }
    db
}

const PREDICATES: [&str; 10] = [
    "meta.x = 2",
    "meta.x IN (0, 1, 4)",
    "meta.x > 1",
    "meta.x BETWEEN 1 AND 3",
    "meta.x IS NULL",
    "NOT (meta.x = 2)",
    "meta.x = 2 AND k = 1",
    "meta.x = 1 OR k = 0",
    "meta.x != 2",
    "id IN (1, 3, 7) AND meta.x >= 1",
];

const SEARCHES: [&str; 9] = [
    "",
    "body MATCH 'red' AND ",
    "MATCH (a)-[:R]->(b) AND ",
    "similarity(vector, $v) > 0.5 AND ",
    "vector NEAR $v AND ",
    "vector NEAR $v AND body MATCH 'red' AND ",
    "vector NEAR $v AND MATCH (a)-[:R]->(b) AND ",
    "vector SPARSE_NEAR $s AND ",
    "vector NEAR_FUSED [$v, $w] AND ",
];

const TAILS: [&str; 8] = [
    " LIMIT 50",
    " LIMIT 2",
    " ORDER BY meta.x LIMIT 50",
    " ORDER BY meta.x DESC LIMIT 3",
    " ORDER BY meta.x DESC, k, id LIMIT 50",
    " ORDER BY meta.x LIMIT 4 OFFSET 2",
    " ORDER BY k, id LIMIT 50",
    " ORDER BY body, id DESC LIMIT 3",
];

/// Every statement on `indexed` as on `plain`.
fn assert_same(db: &Database, when: &str) {
    let same = |sql: &str| {
        let of = |name| run(db, &sql.replace("{c}", name));
        assert_eq!(of("indexed"), of("plain"), "{when}: {sql}");
    };
    for predicate in PREDICATES {
        for search in SEARCHES {
            for tail in TAILS {
                same(&format!(
                    "SELECT * FROM {{c}} WHERE {search}({predicate}){tail}"
                ));
            }
        }
        same(&format!(
            "SELECT * FROM plain p JOIN {{c}} AS o ON p.id = o.id WHERE {} LIMIT 50",
            predicate.replace("meta.x", "o.meta.x")
        ));
        let count = |name: &str| {
            let sql = format!(
                "SELECT meta.x, COUNT(*) FROM {name} WHERE {predicate} GROUP BY meta.x LIMIT 50"
            );
            let query = Parser::parse(&sql).expect("test: parse");
            let mut rows = db
                .execute_aggregate(&query, &HashMap::new())
                .unwrap_or_else(|e| panic!("{sql}: {e}"))
                .as_array()
                .expect("test: groups")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            rows.sort_unstable();
            rows
        };
        assert_eq!(count("indexed"), count("plain"), "{when}: {predicate}");
    }
    for tail in TAILS {
        same(&format!("SELECT * FROM {{c}}{tail}"));
        same(&format!("SELECT DISTINCT meta.x FROM {{c}}{tail}"));
    }
    for join in ["JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN"] {
        same(&format!(
            "SELECT * FROM plain p {join} {{c}} AS o ON p.`meta.x` = o.`meta.x` LIMIT 200"
        ));
    }
}

#[test]
fn a_dotted_index_changes_no_answer() {
    let dir = TempDir::new().expect("test: tempdir");
    let db = fixture(&dir);
    assert_same(&db, "created");
    // 1 has 3 under the literal key, 3 and 9 have 1 there and no nested value.
    let ids = |predicate: &str| -> Vec<u64> {
        run(
            &db,
            &format!("SELECT * FROM indexed WHERE {predicate} LIMIT 50"),
        )
        .into_iter()
        .map(|(id, _)| id)
        .collect()
    };
    assert_eq!(ids("meta.x = 2"), [1, 6, 11]);
    assert_eq!(ids("meta.x = 3"), Vec::<u64>::new());
    assert_eq!(ids("meta.x = 1"), Vec::<u64>::new());
    drop(db);
    let db = Database::open(dir.path()).expect("test: reopen");
    assert_same(&db, "reopened");
}

/// An update moves the entry, a delete and an expiry leave none behind, and
/// a statement that writes by the indexed field writes the rows it reads.
#[test]
fn a_write_moves_the_entry_of_a_dotted_index() {
    let dir = TempDir::new().expect("test: tempdir");
    let db = fixture(&dir);
    for name in ["plain", "indexed"] {
        let collection = db.get_vector_collection(name).expect("test: get");
        let nested = |x: i64| json!({"meta.x": 9, "meta": {"x": x}, "k": 1, "body": "red"});
        let expired = json!({"meta": {"x": 77}, "_veles_expires_at": 1});
        collection
            .upsert(vec![
                point(1, nested(50)),
                point(3, nested(51)),
                point(5, expired),
            ])
            .expect("test: overwrite");
        collection.delete(&[6]).expect("test: delete");
        run(&db, &format!("UPDATE {name} SET k = 8 WHERE meta.x = 50"));
        run(&db, &format!("DELETE FROM {name} WHERE meta.x = 4"));
    }
    assert_same(&db, "written");
    let ids = |predicate: &str| run(&db, &format!("SELECT * FROM indexed WHERE {predicate}"));
    assert_eq!(ids("meta.x = 50").len(), 1);
    assert_eq!(ids("k = 8").len(), 1);
    for gone in ["meta.x = 77", "meta.x = 9", "id = 6", "meta.x = 4"] {
        assert_eq!(ids(gone), Vec::new(), "{gone}");
    }
    drop(db);
    let db = Database::open(dir.path()).expect("test: reopen");
    assert_same(&db, "reopened");
}

/// An `ORDER BY` of a dotted field sorts by a payload key of that very name
/// before the path. An index that holds the path of every row, and could give
/// the whole order, does not replace that sort.
#[test]
fn an_index_that_covers_every_row_leaves_an_order_by_as_it_is() {
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["plain", "indexed"] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let rows = (1..=12).map(|id| {
            let mut payload = json!({"meta": {"x": id * 5 % 13}, "k": id % 2});
            if id % 3 == 0 {
                payload["meta.x"] = json!(13 - id);
            }
            point(id, payload)
        });
        let collection = db.get_vector_collection(name).expect("test: get");
        collection.upsert(rows).expect("test: rows");
    }
    run(&db, "CREATE INDEX ON indexed (`meta.x`)");
    for filter in ["", " WHERE k = 1", " WHERE meta.x >= 2"] {
        for order in ["meta.x", "meta.x DESC", "meta.x, k", "k, meta.x"] {
            for page in ["LIMIT 50", "LIMIT 3", "LIMIT 4 OFFSET 2"] {
                let of = |name| {
                    let sql = format!("SELECT * FROM {name}{filter} ORDER BY {order} {page}");
                    run(&db, &sql)
                };
                assert_eq!(of("indexed"), of("plain"), "{filter} {order} {page}");
            }
        }
    }
}
