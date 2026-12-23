//! A JOIN's row budget, its pushdown and its column names, over chains of
//! joins of every type: each answer is compared with the rows a brute-force
//! join of the fixture gives.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

/// `(id, k, x)` of a side's rows; `None` is a stored `null`.
type Side = &'static [(u64, Option<i64>, Option<i64>)];

const DOCS: Side = &[
    (1, Some(1), Some(10)),
    (2, Some(2), None),
    (3, Some(2), Some(3)),
    (4, None, Some(7)),
    (5, Some(5), Some(8)),
];
const OTHER: Side = &[
    (1, Some(2), Some(1)),
    (2, Some(2), Some(20)),
    (3, Some(1), None),
    (7, Some(7), Some(9)),
];
const THIRD: Side = &[
    (1, Some(9), Some(4)),
    (2, Some(2), Some(6)),
    (3, Some(7), None),
];

/// The payload column that is `x` in `docs` and `other`, `z` in `third`.
fn column(name: &str) -> &'static str {
    if name == "third" {
        "z"
    } else {
        "x"
    }
}

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, rows) in [("docs", DOCS), ("other", OTHER), ("third", THIRD)] {
        db.create_vector_collection(name, 2, DistanceMetric::Euclidean)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: registered");
        let points = rows.iter().map(|&(id, k, v)| {
            // Reason: the ids are single digits.
            #[allow(clippy::cast_precision_loss)]
            let vector = vec![id as f32, 0.0];
            let payload = json!({ "k": k, column(name): v, "meta": { "from": name } });
            Point::new(id, vector, Some(payload))
        });
        collection.upsert(points).expect("test: rows");
    }
    (dir, db)
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let query = Parser::parse(sql).expect("test: parse");
    let params = HashMap::from([("v".to_string(), json!([0.0, 0.0]))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("test: {sql}: {e}"))
}

/// The id of each side of a joined row, then its score.
fn sides(rows: &[SearchResult]) -> Vec<(Vec<Option<u64>>, f32)> {
    let id = |row: &SearchResult, side: &str| {
        let payload = row.point.payload.as_ref()?;
        payload.get(side)?.get("id").and_then(Value::as_u64)
    };
    rows.iter()
        .map(|row| {
            let ids = ["d", "o", "t"].iter().map(|side| id(row, side)).collect();
            (ids, row.score)
        })
        .collect()
}

/// A joined row of the oracle: one position per side joined so far.
type Row = Vec<Option<usize>>;

const TYPES: [&str; 4] = ["INNER", "LEFT", "RIGHT", "FULL"];

/// `rows` joined with `side` on `rows[left].k = side.k`, as `kind` keeps them.
fn join(rows: &[Row], tables: &[Side], left: usize, side: Side, kind: &str) -> Vec<Row> {
    let mut joined = Vec::new();
    let mut matched = vec![false; side.len()];
    for row in rows {
        let key = row[left].and_then(|at| tables[left][at].1);
        let mut found = false;
        for (at, _) in side.iter().enumerate().filter(|(_, r)| key.is_some() && r.1 == key) {
            matched[at] = true;
            found = true;
            joined.push(row.iter().copied().chain([Some(at)]).collect());
        }
        if !found && matches!(kind, "LEFT" | "FULL") {
            joined.push(row.iter().copied().chain([None]).collect());
        }
    }
    if matches!(kind, "RIGHT" | "FULL") {
        let width = rows.first().map_or(tables.len(), Vec::len);
        for (at, _) in matched.iter().enumerate().filter(|(_, m)| !**m) {
            joined.push(std::iter::repeat_n(None, width).chain([Some(at)]).collect());
        }
    }
    joined
}

/// The ids of `docs d {first} JOIN other o ON d.k = o.k {second} JOIN third t
/// ON o.k = t.k`, in the order a join gives them.
fn chain(first: &str, second: &str) -> Vec<Vec<Option<u64>>> {
    let base: Vec<Row> = (0..DOCS.len()).map(|at| vec![Some(at)]).collect();
    let pairs = join(&base, &[DOCS], 0, OTHER, first);
    let rows = join(&pairs, &[DOCS, OTHER], 1, THIRD, second);
    let tables = [DOCS, OTHER, THIRD];
    rows.iter()
        .map(|row| {
            let ids = row.iter().zip(tables);
            ids.map(|(at, side)| at.map(|at| side[at].0)).collect()
        })
        .collect()
}

fn from_chain(first: &str, second: &str) -> String {
    format!(
        "FROM docs d {first} JOIN other o ON d.k = o.k {second} JOIN third t ON o.k = t.k"
    )
}

/// `LIMIT` and `OFFSET` cut the rows of the whole chain, never those of one
/// of its joins: under every pair of join types the page is the slice of the
/// unbounded answer.
#[test]
fn a_page_of_a_chain_is_a_slice_of_its_rows() {
    let (_dir, db) = fixture();
    for first in TYPES {
        for second in TYPES {
            let all = chain(first, second);
            let from = from_chain(first, second);
            for (limit, offset) in [(100, 0), (1, 0), (2, 0), (1, 1), (2, 3), (1, 5)] {
                let sql = format!("SELECT * {from} LIMIT {limit} OFFSET {offset}");
                let ids: Vec<_> = sides(&run(&db, &sql)).into_iter().map(|r| r.0).collect();
                let page: Vec<_> = all.iter().skip(offset).take(limit).cloned().collect();
                assert_eq!(ids, page, "{sql}");
            }
        }
    }
}

/// Beside a search the chain's rows are those of the base rows it found, best
/// first, each with the search's score, at any `LIMIT`.
#[test]
fn a_page_of_a_searched_chain_keeps_the_searchs_order_and_scores() {
    let (_dir, db) = fixture();
    for first in TYPES {
        for second in TYPES {
            let from = from_chain(first, second);
            // The vectors are `[id, 0]`: the search's order is the ids'.
            let all: Vec<_> = chain(first, second)
                .into_iter()
                .filter(|ids| ids[0].is_some())
                .collect();
            for (limit, offset) in [(100, 0), (1, 0), (2, 1)] {
                let sql = format!(
                    "SELECT * {from} WHERE vector NEAR $v LIMIT {limit} OFFSET {offset}"
                );
                let rows = sides(&run(&db, &sql));
                let ids: Vec<_> = rows.iter().map(|row| row.0.clone()).collect();
                let page: Vec<_> = all.iter().skip(offset).take(limit).cloned().collect();
                assert_eq!(ids, page, "{sql}");
                for (ids, score) in rows {
                    // Reason: the ids are single digits.
                    #[allow(clippy::cast_precision_loss)]
                    let distance = ids[0].expect("test: a base row") as f32;
                    assert!((score - distance).abs() < 1e-6, "{sql}: {score}");
                }
            }
        }
    }
}

/// `ORDER BY` and `DISTINCT` read every row of the chain before the page.
#[test]
fn order_by_and_distinct_read_the_whole_chain() {
    let (_dir, db) = fixture();
    for first in TYPES {
        for second in TYPES {
            let from = from_chain(first, second);
            let mut keys: Vec<_> = chain(first, second).iter().map(|ids| ids[1]).collect();
            // A `null` key sorts as the greatest.
            keys.sort_by_key(|id| std::cmp::Reverse((id.is_none(), *id)));
            let sql = format!("SELECT * {from} ORDER BY o.id DESC LIMIT 3");
            let ids: Vec<_> = sides(&run(&db, &sql)).iter().map(|row| row.0[1]).collect();
            assert_eq!(ids, keys[..3], "{sql}");

            keys.dedup();
            let sql = format!("SELECT DISTINCT o.id {from} ORDER BY o.id DESC LIMIT 3");
            let ids: Vec<_> = sides(&run(&db, &sql)).iter().map(|row| row.0[1]).collect();
            assert_eq!(ids, keys[..keys.len().min(3)], "{sql}");
        }
    }
}

/// A predicate on an INNER side holds on the rows of the whole chain: pushed
/// below its join, it would leave a later RIGHT or FULL join's point without
/// the row it matches, and return that point as unmatched.
#[test]
fn a_predicate_on_an_inner_side_survives_a_later_outer_join() {
    let (_dir, db) = fixture();
    let x = |id: Option<u64>| {
        let row = OTHER.iter().find(|row| Some(row.0) == id);
        row.and_then(|row| row.2)
    };
    for first in TYPES {
        for second in TYPES {
            let from = from_chain(first, second);
            for (condition, holds) in [
                ("o.x IS NULL", x as fn(_) -> _),
                ("o.x > 5", x),
                ("NOT (o.x > 5)", x),
            ] {
                let kept = |ids: &Vec<Option<u64>>| match (condition, holds(ids[1])) {
                    ("o.x IS NULL", value) => value.is_none(),
                    ("o.x > 5", value) => value.is_some_and(|x| x > 5),
                    (_, value) => value.is_some_and(|x| x <= 5),
                };
                let sql = format!("SELECT * {from} WHERE {condition} LIMIT 100");
                let ids: Vec<_> = sides(&run(&db, &sql)).into_iter().map(|r| r.0).collect();
                let expected: Vec<_> = chain(first, second).into_iter().filter(kept).collect();
                assert_eq!(ids, expected, "{sql}");
            }
        }
    }
}
