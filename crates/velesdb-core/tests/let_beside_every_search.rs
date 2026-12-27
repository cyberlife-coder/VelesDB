#![cfg(feature = "persistence")]
//! A `LET` beside a search reads the rows that search returns, whichever one
//! it is. The oracle is the statement without the `LET`: its rows and scores,
//! the binding computed from them here, and the page sorted here.

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

const POINTS: u16 = 24;

/// Every search a SELECT runs: index searches and exact scans.
const SEARCHES: &[&str] = &[
    "vector NEAR $v",
    "vector SPARSE_NEAR {1: 1.0, 2: 0.5}",
    "vector NEAR $v AND vector SPARSE_NEAR {1: 1.0, 2: 0.5}",
    "vector NEAR_FUSED [$v, $w]",
    "vector NEAR_FUSED [$v, $w] AND x < 15",
    "similarity(vector, $v) > 0.2",
    "similarity(vector, $v) < 0.9",
    "NOT (similarity(vector, $v) > 0.8)",
    "similarity(vector, $v) > 0.9 OR x = 3",
    "similarity(vector, $v) < 0.9 AND vector SPARSE_NEAR {1: 1.0, 2: 0.5}",
];

fn fixture() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: temporary directory");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "sides"] {
        db.create_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let points = (1..=POINTS).map(|id: u16| {
            let angle = f32::from(id) / 20.0;
            let sparse = SparseVector::new(vec![(1, f32::from(id)), (2, 30.0 - f32::from(id))]);
            Point::with_sparse(
                u64::from(id),
                vec![angle.cos(), angle.sin()],
                Some(json!({"x": id * 7 % 20, "team": id % 3})),
                Some([(String::new(), sparse)].into()),
            )
        });
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert(points.collect::<Vec<_>>())
            .expect("test: upsert");
    }
    (dir, db)
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let params = HashMap::from([
        ("v".to_string(), json!([1.0, 0.0])),
        ("w".to_string(), json!([0.0, 1.0])),
    ]);
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let rows = db.execute_query(&query, &params);
    db.explain_query_with_params(&query, &params)
        .unwrap_or_else(|e| panic!("EXPLAIN {sql}: {e}"));
    rows.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn field(row: &SearchResult, name: &str) -> f64 {
    let payload = row.point.payload.as_ref().expect("test: payload");
    payload[name]
        .as_f64()
        .unwrap_or_else(|| panic!("{name}: {payload}"))
}

/// The rows of `plain` keyed by `id`, each with the binding `k` the test
/// computes from it, best `k` first, ties by id.
fn ranked(plain: &[SearchResult], k: impl Fn(&SearchResult) -> f64) -> Vec<(u64, f64, f32)> {
    let mut rows: Vec<_> = plain.iter().map(|r| (r.point.id, k(r), r.score)).collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    rows
}

fn assert_rows(sql: &str, rows: &[SearchResult], expected: &[(u64, f64, f32)]) {
    let ids = |rows: &[(u64, f64, f32)]| rows.iter().map(|r| r.0).collect::<Vec<_>>();
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r.point.id, field(r, "k"), r.score))
        .collect();
    assert_eq!(ids(&got), ids(expected), "{sql}");
    for (got, expected) in got.iter().zip(expected) {
        assert!(
            (got.1 - expected.1).abs() < 1e-3,
            "{sql}: {got:?} {expected:?}"
        );
        assert!(
            (got.2 - expected.2).abs() < 1e-6,
            "{sql}: {got:?} {expected:?}"
        );
    }
}

#[test]
fn a_binding_reads_the_rows_of_every_search_and_orders_them() {
    let (_dir, db) = fixture();
    for search in SEARCHES {
        for from in ["docs", "docs JOIN sides AS s ON docs.id = s.id"] {
            let where_ = search.replace(" x ", " docs.x ");
            let plain = run(
                &db,
                &format!("SELECT * FROM {from} WHERE {where_} LIMIT 100"),
            );
            assert!(plain.len() > 2, "{search}");
            let bound = "LET s2 = similarity() * 100 LET k = s2 - id * 1 SELECT docs.*, k";
            let k = |r: &SearchResult| {
                let id = u16::try_from(r.point.id).expect("test: small id");
                f64::from(r.score) * 100.0 - f64::from(id)
            };
            let expected = ranked(&plain, k);

            let sql = format!("{bound} FROM {from} WHERE {where_} ORDER BY k DESC LIMIT 100");
            assert_rows(&sql, &run(&db, &sql), &expected);

            let sql =
                format!("{bound} FROM {from} WHERE {where_} ORDER BY k DESC LIMIT 2 OFFSET 1");
            let page = &expected[1..expected.len().min(3)];
            assert_rows(&sql, &run(&db, &sql), page);

            // Without an ORDER BY: the search's own page, each row bound.
            let page = run(&db, &format!("SELECT * FROM {from} WHERE {where_} LIMIT 3"));
            let expected: Vec<_> = page.iter().map(|r| (r.point.id, k(r), r.score)).collect();
            let sql = format!("{bound} FROM {from} WHERE {where_} LIMIT 3");
            assert_rows(&sql, &run(&db, &sql), &expected);
        }
    }
}

#[test]
fn a_binding_reads_the_groups_of_a_ranked_search() {
    let (_dir, db) = fixture();
    for search in &SEARCHES[..5] {
        let select = "SELECT team, COUNT(*) AS n";
        let tail = format!("FROM docs WHERE {search} GROUP BY team");
        let plain = run(&db, &format!("{select} {tail}"));
        let sql = format!("LET k = similarity() * 2 {select}, k {tail} ORDER BY k ASC");
        let mut expected: Vec<_> = plain
            .iter()
            .map(|r| (field(r, "team"), field(r, "n"), f64::from(r.score) * 2.0))
            .collect();
        expected.sort_by(|a, b| a.2.total_cmp(&b.2));
        let got = run(&db, &sql);
        assert_eq!(got.len(), expected.len(), "{sql}");
        for (row, (team, n, k)) in got.iter().zip(expected) {
            assert_eq!((field(row, "team"), field(row, "n")), (team, n), "{sql}");
            assert!((field(row, "k") - k).abs() < 1e-3, "{sql}");
        }
    }
}

/// An aggregate reads no binding: beside one of the searches above, the
/// `LET` is refused rather than ignored, by the run and by the plan.
#[test]
fn an_aggregate_over_such_a_search_refuses_the_binding_it_cannot_read() {
    let (_dir, db) = fixture();
    let params = HashMap::from([("v".to_string(), json!([1.0, 0.0]))]);
    for (search, shape) in [
        ("vector SPARSE_NEAR {1: 1.0}", "SPARSE_NEAR"),
        ("vector NEAR_FUSED [$v, $v]", "NEAR_FUSED"),
        (
            "NOT (similarity(vector, $v) > 0.8)",
            "exhaustive similarity()",
        ),
    ] {
        let sql = format!("LET k = 1.0 SELECT COUNT(*) FROM docs WHERE {search}");
        let query = Parser::parse(&sql).expect("test: parse");
        let run = db.execute_aggregate(&query, &params).expect_err(&sql);
        let plan = db
            .explain_query_with_params(&query, &params)
            .expect_err(&sql);
        for text in [run.to_string(), plan.to_string()] {
            assert!(
                text.contains("beside an aggregate") && text.contains(shape),
                "{text}"
            );
        }
    }
}

/// Rows of `docs` and `sides` that some keys match, and some do not; `w` and
/// `x` are fields of both, `only` of `sides` alone.
fn joinable() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: temporary directory");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, ids) in [("docs", 1..=6u8), ("sides", 4..=9)] {
        db.create_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: create");
        let points = ids.map(|id| {
            let mut payload = json!({ "x": id * 7 % 5, "w": id % 3, "of": name });
            if name == "sides" {
                payload["only"] = json!(id * 3 % 7);
            }
            let vector = vec![f32::from(id), 5.0];
            Point::new(u64::from(id), vector, Some(payload))
        });
        let collection = db.get_vector_collection(name).expect("test: collection");
        collection
            .upsert(points.collect::<Vec<_>>())
            .expect("test: upsert");
    }
    (dir, db)
}

/// A binding's value in a row of the statement without it: `10 * only + x`,
/// of the fields at the row's root, a missing one `0`.
fn blend(row: &SearchResult) -> f64 {
    let read = |name: &str| {
        let payload = row.point.payload.as_ref().expect("test: payload");
        payload[name].as_f64().unwrap_or(0.0)
    };
    10.0 * read("only") + read("x")
}

/// The statement with a binding answers what it answers without one, each row
/// bound to what `blend` reads in it, in the order of the bound values: the
/// row is the joined or the combined one, and the name the binding's,
/// whatever fields the sides or the operands hold under it.
#[test]
fn a_binding_reads_the_joined_and_the_combined_rows() {
    let (_dir, db) = joinable();
    let on = |kind: &str| format!("SELECT * FROM docs {kind} JOIN sides AS s ON docs.id = s.id");
    let ranked_by = "ROW_NUMBER() OVER (ORDER BY id) AS rn";
    let joins = ["INNER", "LEFT", "RIGHT", "FULL"].map(on);
    let windowed = joins
        .clone()
        .map(|sql| sql.replace('*', &format!("docs.*, s.*, {ranked_by}")));
    let filtered = joins
        .clone()
        .map(|sql| sql + " WHERE s.x > 0 OR docs.w = 1");
    let mut statements = [joins, windowed, filtered].concat();
    for operator in ["UNION", "UNION ALL", "INTERSECT", "EXCEPT"] {
        for (left, right) in [("docs", "sides"), ("sides", "docs"), ("docs", "docs")] {
            statements.push(format!(
                "SELECT * FROM {left} {operator} SELECT * FROM {right} WHERE x > 1"
            ));
        }
    }
    statements.push(format!("{} UNION ALL SELECT * FROM sides", on("LEFT")));
    statements.push(format!("SELECT * FROM sides EXCEPT {}", on("INNER")));
    for sql in statements {
        let plain = run(&db, &format!("{sql} LIMIT 100"));
        let may_be_empty = sql.contains("EXCEPT") || sql.contains("INTERSECT");
        assert!(!plain.is_empty() || may_be_empty, "{sql}");
        for name in ["k", "x", "w", "only", "docs", "s"] {
            let mut expected: Vec<_> = plain.iter().map(|r| (blend(r), r.point.id)).collect();
            let mut bound = expected.clone();
            let sql = format!("LET {name} = 10 * only + x {sql}");
            let read = |sql: &str| -> Vec<_> {
                let rows = run(&db, sql);
                rows.iter().map(|r| (field(r, name), r.point.id)).collect()
            };
            let by_value = |a: &(f64, u64), b: &(f64, u64)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
            expected.sort_by(by_value);
            let ordered = format!("{sql} ORDER BY {name} DESC LIMIT 100");
            assert_eq!(read(&ordered), expected, "{ordered}");
            let page = format!("{sql} ORDER BY {name} DESC LIMIT 2 OFFSET 1");
            let expected: Vec<_> = expected.into_iter().skip(1).take(2).collect();
            assert_eq!(read(&page), expected, "{page}");
            let mut unordered = read(&format!("{sql} LIMIT 100"));
            unordered.sort_by(by_value);
            bound.sort_by(by_value);
            assert_eq!(unordered, bound, "{sql}");
        }
    }
}

/// `similarity()` is the row's score, which an `ORDER BY similarity(field, $v)`
/// computes: a binding reads the same one over a table, a JOIN and a compound.
#[test]
fn a_binding_reads_the_score_an_order_by_computes() {
    let (_dir, db) = joinable();
    let scores = |from: &str| -> Vec<_> {
        let rows = run(&db, &format!("LET k = similarity() SELECT * FROM {from}"));
        rows.iter().map(|r| (r.point.id, field(r, "k"))).collect()
    };
    let table = scores("docs d WHERE id > 3 ORDER BY similarity(d.vector, $w) DESC");
    assert!(table.len() == 3 && table[0].1 > table[2].1 && table[2].1 > 0.0);
    for from in [
        "docs d JOIN sides s ON d.id = s.id ORDER BY similarity(d.vector, $w) DESC",
        "docs d WHERE id = 4 UNION SELECT * FROM docs WHERE id > 4 \
         ORDER BY similarity(d.vector, $w) DESC",
    ] {
        assert_eq!(scores(from), table, "{from}");
    }
}

/// An operand's own ORDER BY reads the operand's rows, a binding among them,
/// in every operand but the last; the compound's reads the combined ones.
#[test]
fn an_operand_orders_its_own_rows_by_a_binding() {
    let (_dir, db) = joinable();
    let on = "docs JOIN sides AS s ON docs.id = s.id";
    for from in ["docs", "sides", on] {
        let page = "ORDER BY only * 10 + x DESC LIMIT 2";
        let bound = "ORDER BY x DESC LIMIT 2";
        for other in ["SELECT * FROM sides WHERE x > 1", "SELECT * FROM docs"] {
            for operator in ["UNION", "UNION ALL", "INTERSECT", "EXCEPT"] {
                let ids = |sql: &str| -> Vec<_> {
                    let mut rows = run(&db, sql);
                    rows.sort_by_key(|row| row.point.id);
                    rows.iter().map(|row| (row.point.id, blend(row))).collect()
                };
                for (plain, sql) in [
                    (
                        format!("SELECT * FROM {from} {page} {operator} {other}"),
                        format!("SELECT * FROM {from} {bound} {operator} {other}"),
                    ),
                    (
                        format!("{other} {operator} SELECT * FROM {from} {page} UNION ALL {other}"),
                        format!(
                            "{other} {operator} SELECT * FROM {from} {bound} UNION ALL {other}"
                        ),
                    ),
                ] {
                    let expected = ids(&plain);
                    let bound = run(&db, &format!("LET x = only * 10 + x {sql}"));
                    let mut got: Vec<_> =
                        bound.iter().map(|r| (r.point.id, field(r, "x"))).collect();
                    got.sort_by_key(|row| row.0);
                    let by =
                        |a: &(u64, f64), b: &(u64, f64)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1));
                    let mut expected = expected;
                    expected.sort_by(by);
                    got.sort_by(by);
                    assert_eq!(got, expected, "{sql}");
                }
            }
        }
    }
}
