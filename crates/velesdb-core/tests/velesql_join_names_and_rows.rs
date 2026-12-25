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
        for (at, _) in side
            .iter()
            .enumerate()
            .filter(|(_, r)| key.is_some() && r.1 == key)
        {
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
    format!("FROM docs d {first} JOIN other o ON d.k = o.k {second} JOIN third t ON o.k = t.k")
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
fn a_page_of_a_searched_chain_keeps_its_order_and_scores() {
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
                let sql =
                    format!("SELECT * {from} WHERE vector NEAR $v LIMIT {limit} OFFSET {offset}");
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

/// Whether a WHERE holds for a row, by the `x` of its `docs` and `other`.
type Kept<'a> = &'a dyn Fn(Option<i64>, Option<i64>) -> bool;

/// The WHERE of a JOIN, by the value its bare `x` has: the FROM side's own,
/// under every type of join, with or without an alias, a search beside it, or
/// another side's predicate in the same `OR`.
#[test]
fn a_bare_column_of_the_where_is_the_from_sides_own() {
    let (_dir, db) = fixture();
    let x = |side: Side, id: Option<u64>| {
        let row = side.iter().find(|row| Some(row.0) == id);
        row.and_then(|row| row.2)
    };
    let over = |value: Option<i64>, bound: i64| value.is_some_and(|x| x > bound);
    let kept: [(&str, Kept<'_>); 7] = [
        ("x > 5", &|d, _| over(d, 5)),
        ("x IS NULL", &|d, _| d.is_none()),
        ("NOT (x > 5)", &|d, _| d.is_some_and(|x| x <= 5)),
        ("d.x > 9 OR x > 5", &|d, _| over(d, 5)),
        ("o.x > 15 OR x > 5", &|d, o| over(o, 15) || over(d, 5)),
        ("o.x > 5 AND x > 5", &|d, o| over(o, 5) && over(d, 5)),
        ("o.x > 15 OR meta.from = 'docs'", &|_, _| true),
    ];
    for first in TYPES {
        for second in TYPES {
            let rows = chain(first, second);
            for (condition, holds) in &kept {
                for search in [false, true] {
                    let holds = |ids: &&Vec<Option<u64>>| {
                        let nested = condition.contains("meta") && ids[0].is_none();
                        let o = x(OTHER, ids[1]);
                        let held = if nested {
                            over(o, 15)
                        } else {
                            holds(x(DOCS, ids[0]), o)
                        };
                        held && (!search || ids[0].is_some())
                    };
                    let expected: Vec<_> = rows.iter().filter(holds).cloned().collect();
                    let near = if search { "vector NEAR $v AND " } else { "" };
                    for unaliased in [false, true] {
                        let mut sql = format!(
                            "SELECT * {} WHERE {near}({condition}) LIMIT 100",
                            from_chain(first, second)
                        );
                        if unaliased {
                            sql = sql.replace("docs d", "docs").replace("d.", "docs.");
                        }
                        let rows = run(&db, &sql);
                        let ids: Vec<_> = sides(&rows).into_iter().map(|row| row.0).collect();
                        let expected: Vec<_> = expected
                            .iter()
                            .map(|ids| {
                                let mut ids = ids.clone();
                                if unaliased {
                                    ids[0] = None;
                                }
                                ids
                            })
                            .collect();
                        assert_eq!(ids, expected, "{sql}");
                    }
                }
            }
        }
    }
}

/// Every clause after the WHERE reads a bare name on the joined row, flat,
/// where a later side overwrites an earlier one.
#[test]
fn a_bare_column_after_the_where_is_the_joined_rows_flat_field() {
    let (_dir, db) = fixture();
    for kind in TYPES {
        let from = format!("FROM docs d {kind} JOIN other o ON d.id = o.id");
        let rows = run(&db, &format!("SELECT * {from} LIMIT 100"));
        let flat =
            |row: &SearchResult| row.point.payload.as_ref().expect("test: payload")["x"].clone();
        let mut values: Vec<_> = rows.iter().map(flat).collect();
        let largest = values.iter().filter_map(Value::as_f64).fold(0.0, f64::max);

        let one = |sql: String| {
            let query = Parser::parse(&sql).expect("test: parse");
            db.execute_statement(&query, &HashMap::new())
                .unwrap_or_else(|e| panic!("test: {sql}: {e}"))
                .into_rows()
        };
        let max = one(format!("SELECT MAX(x) AS m {from}"));
        let max = &max[0].point.payload.as_ref().expect("test: payload")["m"];
        assert_eq!(max.as_f64(), Some(largest), "{kind}");
        values.sort_by_key(|v| (v.is_null(), v.as_i64()));
        let ordered = run(&db, &format!("SELECT * {from} ORDER BY x LIMIT 100"));
        assert_eq!(
            ordered.iter().map(flat).collect::<Vec<_>>(),
            values,
            "{kind}"
        );
        values.dedup();
        let distinct = run(
            &db,
            &format!("SELECT DISTINCT x {from} ORDER BY x LIMIT 100"),
        );
        assert_eq!(
            distinct.iter().map(flat).collect::<Vec<_>>(),
            values,
            "{kind}"
        );
        let groups = one(format!("SELECT x, COUNT(*) {from} GROUP BY x ORDER BY x"));
        assert_eq!(
            groups.iter().map(flat).collect::<Vec<_>>(),
            values,
            "{kind}"
        );
    }
}

/// A side's name names that side though every other side has a field of that
/// name (`meta`): its columns, its null id and a later join's key are read as
/// under a name no field bears, over a scan of the joined collection, its
/// ids and its secondary index alike.
#[test]
fn a_side_named_like_a_field_keeps_its_name() {
    let (_dir, db) = fixture();
    let ids = |rows: &[SearchResult], base: &str| -> Vec<Vec<Option<u64>>> {
        let id = |row: &SearchResult, side: &str| {
            let payload = row.point.payload.as_ref().expect("test: payload");
            assert!(payload[side].is_object(), "{side}: {payload}");
            payload[side]["id"].as_u64()
        };
        let mut ids: Vec<_> = rows
            .iter()
            .map(|row| [base, "o", "t"].map(|side| id(row, side)).to_vec())
            .collect();
        ids.sort_unstable();
        ids
    };
    let rows = |base: &str, kind: &str, key: &str| {
        let sql = format!(
            "SELECT * FROM docs {base} {kind} JOIN other o ON {base}.{key} = o.{key} \
             LEFT JOIN third t ON {base}.k = t.k LIMIT 100"
        );
        ids(&run(&db, &sql), base)
    };
    let expected: Vec<_> = TYPES
        .iter()
        .flat_map(|kind| ["k", "id"].map(|key| (*kind, key, rows("d", kind, key))))
        .collect();
    for indexed in [false, true] {
        if indexed {
            let other = db.get_vector_collection("other").expect("test: registered");
            other.create_index("k").expect("test: index");
        }
        for (kind, key, expected) in &expected {
            let found = rows("meta", kind, key);
            assert_eq!(&found, expected, "{kind} on {key}, indexed: {indexed}");
        }
    }
}

/// A joined table that goes by an alias lends its own name to no side: where
/// an earlier side goes by that name, a condition on it reads the earlier
/// side alone. The rows are those of the statement whose earlier side has a
/// name of its own.
#[test]
fn a_joined_table_s_own_name_beside_its_alias_names_no_side() {
    let (_dir, db) = fixture();
    let mut answered = 0;
    // `@` is the side that takes the name of the table joined as `o`.
    for (from, table) in [
        ("docs AS @ {} JOIN docs AS o ON o.id = @.k", "docs"),
        ("docs AS @ {} JOIN other AS o ON @.k = o.id", "other"),
        ("docs AS @ {} JOIN third AS o USING (id)", "third"),
        (
            "other AS p JOIN docs AS @ ON @.k = p.k {} JOIN docs AS o ON o.id = @.k",
            "docs",
        ),
    ] {
        for kind in TYPES {
            for condition in [
                "@.x = 3",
                "@.x = 3 AND o.id > 0",
                "@.k = 2 OR @.x = 10",
                "NOT (@.x = 3)",
            ] {
                let read = |name: &str| {
                    let from = from.replace("{}", kind);
                    let sql = format!("SELECT * FROM {from} WHERE {condition} LIMIT 100")
                        .replace('@', name);
                    let id = |row: &SearchResult, side: &str| {
                        let payload = row.point.payload.as_ref().expect("test: payload");
                        payload[side]["id"].as_u64()
                    };
                    let rows = run(&db, &sql);
                    let ids: Vec<_> = rows.iter().map(|r| (id(r, name), id(r, "o"))).collect();
                    ids
                };
                let own = read("own");
                assert_eq!(read(table), own, "{kind} {from} WHERE {condition}");
                answered += own.len();
            }
        }
    }
    // A bare column is the FROM side's own, whatever name that side goes by.
    let rows = run(
        &db,
        "SELECT * FROM docs JOIN docs AS o ON o.id = docs.k WHERE x = 3",
    );
    assert_eq!(rows.iter().map(|r| r.point.id).collect::<Vec<_>>(), [3]);
    assert!(answered > 50, "the conditions hold for rows: {answered}");
}
