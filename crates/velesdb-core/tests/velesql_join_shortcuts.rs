//! A JOIN answers the same rows however the joined points are read: by id, by
//! a secondary index on the join column, or all of them. Each answer is
//! compared with a nested loop written from the specification ("Joined rows").
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use proptest::prelude::*;
use serde_json::{json, Map, Value};
use velesdb_core::velesql::{merge_side, scope_base, Parser};
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

const TABLES: [&str; 3] = ["docs", "other", "third"];
const ALIASES: [&str; 3] = ["d", "o", "t"];
const TWO_53: u64 = 1 << 53;

/// `(id, payload)` of a collection's points, in the order they are written.
type Rows = Vec<(u64, Value)>;

/// `(id, score, payload)` of a joined row.
type Joined = (u64, f32, Value);

/// The three collections, with a secondary index on every key column of the
/// joined ones when `indexed`.
fn database(sides: &[Rows; 3], indexed: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for (table, rows) in TABLES.into_iter().zip(sides) {
        db.create_vector_collection(table, 2, DistanceMetric::Euclidean)
            .expect("test: create");
        let collection = db.get_vector_collection(table).expect("test: registered");
        let points = rows.iter().map(|(id, payload)| {
            // Reason: the ids are two-digit numbers.
            #[allow(clippy::cast_precision_loss)]
            let vector = vec![*id as f32, 0.0];
            Point::new(*id, vector, Some(payload.clone()))
        });
        collection.upsert(points).expect("test: rows");
        if indexed && table != "docs" {
            for column in ["k", "j", "meta.k"] {
                collection.create_index(column).expect("test: index");
            }
        }
    }
    (dir, db)
}

fn run(db: &Database, sql: &str) -> Vec<SearchResult> {
    let query = Parser::parse(sql).expect("test: parse");
    let params = HashMap::from([("v".to_string(), json!([0.0, 0.0]))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("test: {sql}: {e}"))
}

/// The id of each side of a joined row.
fn sides(rows: &[SearchResult]) -> Vec<Vec<Option<u64>>> {
    rows.iter()
        .map(|row| {
            let payload = row.point.payload.as_ref().expect("test: payload");
            let id = |side: &&str| payload.get(*side).map(|side| side["id"].as_u64());
            ALIASES.iter().filter_map(id).collect()
        })
        .collect()
}

fn whole(rows: Vec<SearchResult>) -> Vec<Joined> {
    rows.into_iter()
        .map(|row| {
            let payload = row.point.payload.unwrap_or_default();
            (row.point.id, row.score, payload)
        })
        .collect()
}

/// One JOIN of a chain: its type, and the columns its `ON` equates, the first
/// read on the side at `from`.
#[derive(Debug, Clone)]
struct Join {
    kind: &'static str,
    from: usize,
    base: &'static str,
    side: &'static str,
}

/// `FROM docs d` and its joins, as SQL.
fn from_clause(joins: &[Join]) -> String {
    let join = |(at, join): (usize, &Join)| {
        let (table, alias, from) = (TABLES[at + 1], ALIASES[at + 1], ALIASES[join.from]);
        let on = format!("{from}.`{}` = {alias}.`{}`", join.base, join.side);
        format!(" {} JOIN {table} {alias} ON {on}", join.kind)
    };
    let joins: Vec<String> = joins.iter().enumerate().map(join).collect();
    format!("FROM docs d{}", joins.concat())
}

/// The value of `column` in `payload`, a dotted name being a path.
fn at_path<'a>(payload: &'a Value, column: &str) -> Option<&'a Value> {
    column
        .split('.')
        .try_fold(payload, |at, key| at.as_object()?.get(key))
}

/// A number by its exact value: its integral part, and its fraction's bits.
fn exact(number: &serde_json::Number) -> (i128, u64) {
    let integer = number.as_i64().map(i128::from);
    if let Some(integer) = integer.or_else(|| number.as_u64().map(i128::from)) {
        return (integer, 0);
    }
    let float = number.as_f64().expect("test: a number");
    // Reason: the fixture's floats are small.
    #[allow(clippy::cast_possible_truncation)]
    let integral = float.trunc() as i128;
    (integral, float.fract().abs().to_bits())
}

/// Whether two values join: neither is `NULL`, and they are equal.
fn joins(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::Number(a), Value::Number(b)) => exact(a) == exact(b),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| joins(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| joins(a, b)))
        }
        _ => a == b,
    }
}

/// The joined rows of `base` by a nested loop over each side's live points in
/// ascending id order.
fn nested_loops(base: Vec<SearchResult>, stored: &[Rows; 3], chain: &[Join]) -> Vec<Joined> {
    let mut rows: Vec<Joined> = whole(base)
        .into_iter()
        .map(|(id, score, payload)| (id, score, scope_base(Some(payload), "d", id)))
        .collect();
    for (at, join) in chain.iter().enumerate() {
        let live = |point: &&(u64, Value)| point.1.get("_veles_expires_at").is_none();
        let mut side: Rows = stored[at + 1].iter().filter(live).cloned().collect();
        side.sort_by_key(|(id, _)| *id);
        rows = one_loop(rows, &side, join, ALIASES[at + 1], &ALIASES[..=at]);
    }
    rows
}

fn fields(payload: &Value) -> Map<String, Value> {
    payload.as_object().expect("test: object").clone()
}

/// `side`'s point as a join key reads it: `id` is its point id.
fn held(point: &(u64, Value), column: &str) -> Option<Value> {
    if column == "id" {
        return Some(json!(point.0));
    }
    at_path(&point.1, column).cloned()
}

fn one_loop(
    rows: Vec<Joined>,
    side: &Rows,
    join: &Join,
    alias: &str,
    prior: &[&str],
) -> Vec<Joined> {
    let mut nulls = Map::from_iter([("id".to_string(), Value::Null)]);
    for (_, payload) in side {
        nulls.extend(fields(payload).into_iter().map(|(k, _)| (k, Value::Null)));
    }
    let mut unmatched: Vec<bool> = vec![true; side.len()];
    let mut out = Vec::new();
    for (id, score, row) in rows {
        let key = at_path(&row[ALIASES[join.from]], join.base).cloned();
        let before = out.len();
        for (point, unmatched) in side.iter().zip(&mut unmatched) {
            let pair = key.as_ref().zip(held(point, join.side));
            if pair.is_some_and(|(key, held)| joins(key, &held)) {
                *unmatched = false;
                let row = Some(row.clone());
                let row = merge_side(row, alias, prior, &fields(&point.1), Some(point.0));
                out.push((id, score, row));
            }
        }
        if out.len() == before && matches!(join.kind, "LEFT" | "FULL") {
            let row = merge_side(Some(row), alias, prior, &nulls, None);
            out.push((id, score, row));
        }
    }
    if matches!(join.kind, "RIGHT" | "FULL") {
        let absent = prior
            .iter()
            .map(|a| ((*a).to_string(), json!({"id": null})));
        let absent = Value::Object(absent.collect());
        for ((id, payload), _) in side.iter().zip(unmatched).filter(|(_, alone)| *alone) {
            let row = Some(absent.clone());
            let row = merge_side(row, alias, prior, &fields(payload), Some(*id));
            out.push((*id, 0.0, row));
        }
    }
    out
}

/// A join key as a payload stores it; `None` leaves the field out.
fn key() -> impl Strategy<Value = Option<Value>> {
    prop_oneof![
        2 => Just(None),
        2 => Just(Some(Value::Null)),
        8 => (1..6_u64).prop_map(|n| Some(json!(n))),
        2 => (1..4_i32).prop_map(|n| Some(json!(f64::from(n)))),
        1 => Just(Some(json!(1.5))),
        1 => Just(Some(json!("1"))),
        1 => Just(Some(json!(true))),
        2 => (0..3_u64).prop_map(|n| Some(json!(TWO_53 + n))),
        1 => Just(Some(json!([1, 2]))),
        1 => Just(Some(json!([1.0, 2]))),
        1 => Just(Some(json!({"a": 1}))),
    ]
}

/// The points of one collection: distinct ids written in any order, some
/// expired, with fields every side has (`x`), fields named like a side (`d`,
/// `o`, `t`) and a field of its own.
fn points(own: &'static str, most: usize) -> impl Strategy<Value = Rows> {
    let payload = (key(), key(), key(), any::<[bool; 4]>(), 0..9_u32);
    prop::collection::btree_map(1..24_u64, (any::<u32>(), payload), 0..=most).prop_map(move |map| {
        let mut rows: Vec<_> = map.into_iter().collect();
        rows.sort_by_key(|(_, (order, _))| *order);
        rows.into_iter()
            .map(|(id, (_, (k, j, nested, has, x)))| {
                let named = has[1].then(|| json!(x));
                let fields = [
                    ("k", k),
                    ("j", j),
                    ("meta", nested.map(|k| json!({"k": k}))),
                    ("x", has[0].then(|| json!(x))),
                    ("d", named.clone()),
                    ("t", named),
                    ("o", has[2].then(|| json!("o"))),
                    (own, Some(json!(id))),
                    ("_veles_expires_at", (has[3] && x < 3).then(|| json!(5))),
                ];
                let stored = fields.into_iter().filter_map(|(name, value)| {
                    let value = value?;
                    Some((name.to_string(), value))
                });
                (id, Value::Object(stored.collect()))
            })
            .collect()
    })
}

/// Chains of one or two joins, of every type, on ids and payload columns.
fn chain() -> impl Strategy<Value = Vec<Join>> {
    let column = || prop::sample::select(vec!["id", "k", "k", "j", "meta.k"]);
    let kind = prop::sample::select(vec!["INNER", "LEFT", "LEFT", "RIGHT", "FULL"]);
    let join = (kind, 0..2_usize, column(), column(), any::<bool>());
    prop::collection::vec(join, 1..=2).prop_map(|joins| {
        joins
            .into_iter()
            .enumerate()
            .map(|(at, (kind, from, base, side, on_ids))| Join {
                kind,
                from: from.min(at),
                base: if on_ids { "id" } else { base },
                side: if on_ids { "id" } else { side },
            })
            .collect()
    })
}

/// A chain without the rows of joined points no base row matches: what runs
/// beside a search of the FROM side, which no such row can hold.
fn of_base_rows(chain: &[Join]) -> Vec<Join> {
    let join = |join: &Join| Join {
        kind: match join.kind {
            "RIGHT" => "INNER",
            "FULL" => "LEFT",
            kept => kept,
        },
        ..join.clone()
    };
    chain.iter().map(join).collect()
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(96)
    })]

    /// Rows, order, scores and every column are those of the nested loop,
    /// with an index on the join columns and without: for the whole answer,
    /// for a page of it, and beside a search.
    #[test]
    fn a_join_answers_the_nested_loop_however_it_reads(
        docs in points("a", 7),
        other in points("b", 9),
        third in points("c", 6),
        chains in prop::collection::vec((chain(), 0..5_usize, 0..4_usize), 6),
    ) {
        let stored = [docs, other, third];
        for indexed in [false, true] {
            let (_dir, db) = database(&stored, indexed);
            let base = |tail: &str| run(&db, &format!("SELECT * FROM docs d {tail} LIMIT 1000"));
            let near = "WHERE vector NEAR $v";
            for (chain, limit, offset) in &chains {
                let sql = format!("SELECT * {}", from_clause(chain));
                let expected = nested_loops(base(""), &stored, chain);
                let rows = whole(run(&db, &format!("{sql} LIMIT 1000")));
                prop_assert_eq!(&rows, &expected, "indexed: {}, {}", indexed, &sql);
                let rows = whole(run(&db, &format!("{sql} LIMIT {limit} OFFSET {offset}")));
                let page: Vec<_> = expected.into_iter().skip(*offset).take(*limit).collect();
                prop_assert_eq!(rows, page, "a page, indexed: {}, {}", indexed, &sql);
                let expected = nested_loops(base(near), &stored, &of_base_rows(chain));
                let rows = whole(run(&db, &format!("{sql} {near} LIMIT 1000")));
                prop_assert_eq!(rows, expected, "searched, indexed: {}, {}", indexed, &sql);
            }
        }
    }
}

/// Two documents and the joined points the regressions below read.
fn regressions(indexed: bool) -> (tempfile::TempDir, Database) {
    let expired = json!({"k": 1, "y": "gone", "_veles_expires_at": 5});
    let stored = [
        vec![
            (1, json!({"k": 1, "j": 5, "x": 7})),
            (2, json!({"k": 2, "j": 6, "x": 8})),
        ],
        vec![(1, expired), (5, json!({"k": 5, "j": 5, "x": 9}))],
        vec![(1, json!({"k": 1})), (5, json!({"k": 5}))],
    ];
    database(&stored, indexed)
}

/// A later join reads its key on the side its `ON` names, though an earlier
/// join laid another side's field of that name flat on the row.
#[test]
fn an_indexed_join_reads_its_key_on_the_side_it_names() {
    let sql = "SELECT * FROM docs d JOIN other o ON d.j = o.j JOIN third t ON d.k = t.k";
    for indexed in [false, true] {
        let (_dir, db) = regressions(indexed);
        let rows = sides(&run(&db, sql));
        assert_eq!(rows, [[Some(1), Some(5), Some(1)]], "indexed: {indexed}");
    }
}

/// A row whose only match has expired is a row without a match: LEFT keeps
/// it, though the index still names the point.
#[test]
fn a_left_join_keeps_a_row_whose_only_match_expired() {
    let sql = "SELECT * FROM docs d LEFT JOIN other o ON d.k = o.k ORDER BY d.id";
    for indexed in [false, true] {
        let (_dir, db) = regressions(indexed);
        let rows = sides(&run(&db, sql));
        let expected = [[Some(1), None], [Some(2), None]];
        assert_eq!(rows, expected, "indexed: {indexed}");
    }
}

/// A LEFT row without a match carries every column of the joined collection
/// as `null`, though neither the index nor the id lookup read a point of it.
#[test]
fn an_unmatched_left_row_nulls_every_joined_column() {
    for indexed in [false, true] {
        let (_dir, db) = regressions(indexed);
        for on in ["d.id = o.id", "d.k = o.k"] {
            let sql = format!("SELECT * FROM docs d LEFT JOIN other o ON {on} ORDER BY d.id");
            for row in run(&db, &sql) {
                let payload = row.point.payload.expect("test: payload");
                for side in [&payload, &payload["o"]] {
                    let nulls = ["id", "j", "k", "x"].map(|column| side.get(column));
                    assert_eq!(nulls, [Some(&Value::Null); 4], "{sql}, indexed: {indexed}");
                }
            }
        }
    }
}

/// A row's matches come by ascending id, so a LIMIT keeps the same ones with
/// an index on the join column, without one, and under a pushed filter.
#[test]
fn a_limit_keeps_the_first_ids_with_or_without_an_index() {
    let many = (1..=20)
        .rev()
        .map(|id| (id, json!({"k": 1, "j": 1})))
        .collect();
    let stored = [vec![(1, json!({"k": 1}))], many, vec![]];
    for indexed in [false, true] {
        let (_dir, db) = database(&stored, indexed);
        for filter in ["", "WHERE o.j = 1"] {
            let sql = format!("SELECT * FROM docs d JOIN other o ON d.k = o.k {filter} LIMIT 3");
            let rows = sides(&run(&db, &sql));
            let expected = [1, 2, 3].map(|id| [Some(1), Some(id)]);
            assert_eq!(rows, expected, "{sql}, indexed: {indexed}");
        }
    }
}

/// A dotted join column is a path into the payload, and its index holds the
/// value at that path, not one a field spelled with the dot stores.
#[test]
fn a_dotted_join_column_matches_by_its_path_with_or_without_its_index() {
    let nested = |id: u64| (id, json!({"meta": {"k": id}, "meta.k": 5 - id}));
    let stored = [
        vec![nested(1), nested(2)],
        vec![nested(2), nested(3)],
        vec![],
    ];
    let sql = "SELECT * FROM docs d JOIN other o ON d.`meta.k` = o.`meta.k`";
    for indexed in [false, true] {
        let (_dir, db) = database(&stored, indexed);
        let rows = sides(&run(&db, sql));
        assert_eq!(rows, [[Some(2), Some(2)]], "indexed: {indexed}");
    }
}
