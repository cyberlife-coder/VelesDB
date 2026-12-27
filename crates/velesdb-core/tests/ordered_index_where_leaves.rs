//! An `ORDER BY` reads its page from an ordered index only when the index's
//! walk evaluates the whole WHERE: every kind of leaf, alone and combined,
//! answers the same rows with the same scores whether the ORDER BY field is
//! indexed (`x`), not indexed (`y`, the same values) or absent, whatever the
//! `LIMIT`, under an observer's row scope or not.

#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::{CompareOp, Comparison, Condition, Parser};
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, DistanceMetric, GraphEdge, Point,
    QueryAccessContext, QueryOperationKind,
};

/// Scopes the rows to tenant `a` while `on`; the graph is free to walk.
#[derive(Default)]
struct TenantScope {
    on: Mutex<bool>,
}

impl DatabaseObserver for TenantScope {
    fn on_query_request(&self, ctx: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        if !*self.on.lock() || ctx.operation == QueryOperationKind::GraphTraversal {
            return Ok(AccessDecision::Allow);
        }
        let mut scope = AccessScope::default();
        scope.filter = Some(Condition::Comparison(Comparison {
            column: "tenant".to_string(),
            operator: CompareOp::Eq,
            value: velesdb_core::velesql::Value::String("a".to_string()),
        }));
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

const ROWS: u64 = 24;

fn payload(id: u64) -> Value {
    let rank = id * 7 % 12;
    let body = ["apple pie", "plum tart", "apple plum", "bread"][usize::try_from(id % 4).unwrap()];
    json!({
        "x": rank, "y": rank, "k": id % 3, "body": body,
        "tenant": if id % 5 < 3 { "a" } else { "b" },
        "tags": if id.is_multiple_of(2) { json!(["red", "big"]) } else { json!(["blue"]) },
        "maybe": if id % 4 == 1 { Value::Null } else { json!(id) },
        "place": {"lat": 48.0 + f64::from(u32::try_from(id % 6).unwrap()), "lng": 2.0},
    })
}

fn point(id: u64) -> Point {
    let angle = f32::from(u16::try_from(id).unwrap()) * 0.11;
    let sparse = SparseVector::new(vec![
        (1, angle + 0.1),
        (u32::try_from(id % 4).unwrap() + 2, 1.0),
    ]);
    let mut point = Point::new(id, vec![angle.cos(), angle.sin()], Some(payload(id)));
    point.sparse_vectors = Some(BTreeMap::from([(String::new(), sparse)]));
    point
}

fn fixture() -> (TempDir, Database, Arc<TenantScope>) {
    let scope = Arc::new(TenantScope::default());
    let dir = TempDir::new().expect("test: tempdir");
    let db = Database::open_with_observer(dir.path(), scope.clone()).expect("test: open");
    db.create_vector_collection("c", 2, DistanceMetric::Cosine)
        .expect("test: create");
    let c = db.get_vector_collection("c").expect("test: get");
    c.upsert((1..=ROWS).map(point).collect::<Vec<_>>())
        .expect("test: upsert");
    for id in (1..ROWS).step_by(2) {
        let edge = GraphEdge::new(id, id, id + 1, "R").expect("test: edge");
        c.add_edge(edge).expect("test: add edge");
    }
    c.create_index("x").expect("test: index x");
    (dir, db, scope)
}

/// Every kind of leaf a WHERE holds.
const LEAVES: [&str; 17] = [
    "x >= 4",
    "x IN (1, 3, 5, 7, 9)",
    "x BETWEEN 2 AND 9",
    "id IN (1, 2, 3, 5, 8, 13, 21)",
    "body LIKE '%pie'",
    "maybe IS NOT NULL",
    "tags CONTAINS 'red'",
    "body CONTAINS_TEXT 'plum'",
    "GEO_DISTANCE(place, 48.0, 2.0) < 250000",
    "GEO_BBOX(place, 47.5, 1.0, 50.5, 3.0)",
    "body MATCH 'apple'",
    "vector NEAR $v",
    "vector NEAR_FUSED [$v, $w] USING FUSION 'rrf'",
    "vector SPARSE_NEAR $s",
    "similarity(vector, $v) > 0.5",
    "MATCH (c)-[:R]->(n)",
    "vector NEAR $v AND body MATCH 'apple'",
];

/// The WHERE each leaf is read in; `k = 1` is what is left of one whose leaf
/// is dropped.
const CONTEXTS: [&str; 6] = [
    "{leaf}",
    "{leaf} AND k = 1",
    "k = 1 AND ({leaf} AND x >= 0)",
    "NOT ({leaf}) AND k = 1",
    "({leaf}) OR k = 1",
    "(({leaf}) OR k = 1) AND x < 9",
];

/// The ids and scores `sql` answers, in order, or its refusal.
type Answer = Result<Vec<(u64, u32)>, String>;

fn answer(db: &Database, sql: &str) -> Answer {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let params = HashMap::from([
        ("v".to_string(), json!([1.0, 0.2])),
        ("w".to_string(), json!([0.1, 1.0])),
        ("s".to_string(), json!({"1": 1.0, "3": 0.5})),
    ]);
    let rows = db.execute_query(&query, &params);
    let rows = rows.map_err(|e| e.to_string())?;
    let read = |row: &velesdb_core::SearchResult| (row.point.id, row.score.to_bits());
    Ok(rows.iter().map(read).collect())
}

fn sorted(answer: &Answer) -> Answer {
    answer.clone().map(|mut rows| {
        rows.sort_unstable();
        rows
    })
}

const ORDERS: [&str; 4] = [
    "ORDER BY {field}",
    "ORDER BY {field} DESC",
    "ORDER BY {field} DESC, k",
    "ORDER BY {field}, id DESC",
];

/// What the answers to one WHERE have wrong, whatever it holds.
fn mismatches(db: &Database, condition: &str) -> Vec<String> {
    let ask = |rest: &str| answer(db, &format!("SELECT * FROM c WHERE {condition} {rest}"));
    let unordered = sorted(&ask("LIMIT 100"));
    let mut wrong = Vec::new();
    for order in ORDERS {
        let by = |field: &str, page: &str| {
            let order = order.replace("{field}", field);
            ask(&format!("{order} {page}"))
        };
        let whole = by("y", "LIMIT 100");
        if sorted(&whole) != unordered {
            wrong.push(format!("{condition} {order}: not the rows of no ORDER BY"));
        }
        for (limit, offset) in [(100, 0), (5, 0), (2, 3)] {
            let page = format!("LIMIT {limit} OFFSET {offset}");
            let expected = whole
                .clone()
                .map(|rows| rows.into_iter().skip(offset).take(limit).collect());
            for field in ["x", "y"] {
                if by(field, &page) != expected {
                    wrong.push(format!("{condition} {order} {page}, by {field}"));
                }
            }
        }
    }
    wrong
}

fn conditions() -> impl Iterator<Item = String> {
    let read_in = |leaf: &'static str| CONTEXTS.map(|context| context.replace("{leaf}", leaf));
    LEAVES.into_iter().flat_map(read_in)
}

fn ids(answer: &Answer) -> Option<Vec<u64>> {
    let rows = sorted(answer).ok()?;
    Some(rows.into_iter().map(|(id, _)| id).collect())
}

#[test]
fn an_ordered_index_answers_what_the_whole_where_selects() {
    let (_dir, db, scope) = fixture();
    let in_scope = |id: &u64| id % 5 < 3;
    let (mut wrong, mut answered) = (Vec::new(), 0);
    for condition in conditions() {
        *scope.on.lock() = false;
        wrong.extend(mismatches(&db, &condition));
        let sql = format!("SELECT * FROM c WHERE {condition} ORDER BY x LIMIT 100");
        let mut expected = ids(&answer(&db, &sql));
        answered += usize::from(expected.is_some());

        *scope.on.lock() = true;
        let scoped = mismatches(&db, &condition);
        wrong.extend(scoped.iter().map(|sql| format!("scoped: {sql}")));
        if let Some(rows) = expected.as_mut() {
            rows.retain(in_scope);
        }
        if ids(&answer(&db, &sql)) != expected {
            wrong.push(format!("scoped: {sql}: not the rows in scope"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    assert!(answered > 70, "{answered} of {} run", LEAVES.len() * 6);
}

/// Whether the row of an id holds a predicate.
type Holds = fn(&u64) -> bool;

/// A leaf beside another selects the rows that hold both: neither is dropped,
/// whichever way the rows are fetched.
#[test]
fn a_leaf_beside_another_keeps_both() {
    let (_dir, db, _scope) = fixture();
    let beside: [(&str, Holds); 3] = [
        ("k = 1", |id| id % 3 == 1),
        ("MATCH (c)-[:R]->(n)", |id| id % 2 == 1),
        ("NOT (body MATCH 'plum')", |id| id % 4 == 0 || id % 4 == 3),
    ];
    let mut wrong = Vec::new();
    for leaf in LEAVES {
        let alone = answer(&db, &format!("SELECT * FROM c WHERE {leaf} LIMIT 100"));
        let alone = ids(&alone).unwrap_or_else(|| panic!("{leaf} runs"));
        for (other, holds) in beside {
            let both: Vec<u64> = alone.iter().copied().filter(holds).collect();
            for order in ["", "ORDER BY x", "ORDER BY y"] {
                let sql = format!("SELECT * FROM c WHERE {leaf} AND {other} {order} LIMIT 100");
                let answered = answer(&db, &sql);
                if ids(&answered).as_ref() != Some(&both) {
                    wrong.push((sql, answered.err()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// A `NEAR_FUSED` returns its `LIMIT` of the rows its graph predicates admit,
/// one or several, best first: it reads past the rows they refuse.
#[test]
fn a_fused_search_fills_its_limit_with_the_rows_its_patterns_admit() {
    let (_dir, db, _scope) = fixture();
    // Every odd id starts an edge to the next id, whose `k` is `id % 3`.
    let patterns: [(&str, Holds); 3] = [
        ("MATCH (a)-[:R]->(b)", |id| id % 2 == 1),
        ("MATCH (a)-[:R]->(b) AND MATCH (m)-[:R]->(n {k: 1})", |id| {
            id % 2 == 1 && id % 3 == 0
        }),
        (
            "MATCH (a)-[:R]->(b) AND NOT MATCH (m)-[:R]->(n {k: 1})",
            |id| id % 2 == 1 && id % 3 != 0,
        ),
    ];
    let fused = "SELECT * FROM c WHERE vector NEAR_FUSED [$v, $w] USING FUSION 'rrf'";
    let all = answer(&db, &format!("{fused} LIMIT 100")).expect("test: runs");
    for (pattern, holds) in patterns {
        let mut admitted = all.clone();
        admitted.retain(|(id, _)| holds(id));
        for limit in [3, 100] {
            let sql = format!("{fused} AND {pattern} LIMIT {limit}");
            let page: Vec<u64> = admitted.iter().take(limit).map(|(id, _)| *id).collect();
            let rows = answer(&db, &sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
            let read: Vec<u64> = rows.iter().map(|(id, _)| *id).collect();
            assert_eq!(read, page, "{sql}");
        }
    }
}

/// The rows of the reported statements, by hand: a word's rows hold it.
#[test]
fn a_text_match_beside_a_metadata_condition_keeps_its_word() {
    let (_dir, db, _scope) = fixture();
    let sql = "SELECT * FROM c WHERE body MATCH 'apple' AND k = 1 ORDER BY x LIMIT 100";
    let expected: Vec<u64> = (1..=ROWS).filter(|id| id % 2 == 0 && id % 3 == 1).collect();
    assert_eq!(ids(&answer(&db, sql)), Some(expected));
}
