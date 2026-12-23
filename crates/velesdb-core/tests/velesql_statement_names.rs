//! The FROM side's qualifier, in every clause of a SELECT: `d.x` in
//! `FROM docs d` is the row's `x` wherever it is written, and an output
//! column keeps the name the statement gives it.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::{json, Value};
use velesdb_core::collection::search::query::projection::project_query_results;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, SearchResult};

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let rows = [
        (1, json!("a"), json!(5), 3.0),
        (2, json!("b"), json!(9), 1.0),
        (3, json!("a"), Value::Null, 2.0),
        (4, Value::Null, json!(1), 5.0),
        (5, json!("b"), json!(7), 4.0),
    ];
    let points = rows.map(|(id, cat, x, far)| {
        let payload = json!({
            "cat": cat, "x": x, "emb": [far, 0.0], "meta": { "lang": cat },
        });
        point(id, payload)
    });
    db.get_vector_collection("docs")
        .expect("test: registered")
        .upsert(points)
        .expect("test: rows");
    (dir, db)
}

fn params() -> HashMap<String, Value> {
    HashMap::from([("v".to_string(), json!([0.0, 0.0]))])
}

/// A point at `(id, 0)`.
fn point(id: u16, payload: Value) -> Point {
    Point::new(id.into(), vec![f32::from(id), 0.0], Some(payload))
}

/// The rows `sql` publishes, as the server and the CLI build them.
fn published(db: &Database, sql: &str) -> Vec<Value> {
    let query = Parser::parse(sql).expect("test: parse");
    let fail = |e| panic!("test: {sql}: {e}");
    if query.select.is_aggregation_query() && query.compound.is_none() {
        return match db.execute_aggregate(&query, &params()).unwrap_or_else(fail) {
            Value::Array(rows) => rows,
            row => vec![row],
        };
    }
    let rows = db.execute_query(&query, &params());
    project_query_results(&rows.unwrap_or_else(|e| panic!("test: {sql}: {e}")), &query)
}

/// `(the statement, the same one written with bare names)`; `{d}` stands for
/// the FROM side's qualifier. A qualified output column is renamed by `AS` in
/// the bare statement, so both publish the same rows.
const STATEMENTS: [(&str, &str); 24] = [
    ("SELECT {d}cat, {d}x FROM docs{as}", r#"SELECT cat AS "{d}cat", x AS "{d}x" FROM docs"#),
    ("SELECT {d}id, {d}cat AS c FROM docs{as}", r#"SELECT id AS "{d}id", cat AS c FROM docs"#),
    ("SELECT {d}meta.lang AS l FROM docs{as}", "SELECT meta.lang AS l FROM docs"),
    ("SELECT x FROM docs{as} WHERE {d}x > 4", "SELECT x FROM docs WHERE x > 4"),
    ("SELECT x FROM docs{as} ORDER BY {d}x DESC", "SELECT x FROM docs ORDER BY x DESC"),
    ("SELECT id FROM docs{as} ORDER BY {d}cat, {d}x", "SELECT id FROM docs ORDER BY cat, x"),
    (
        "SELECT id FROM docs{as} ORDER BY similarity({d}emb, $v)",
        "SELECT id FROM docs ORDER BY similarity(emb, $v)",
    ),
    (
        "SELECT id FROM docs{as} ORDER BY similarity({d}vector, $v) DESC LIMIT 3",
        "SELECT id FROM docs ORDER BY similarity(vector, $v) DESC LIMIT 3",
    ),
    (
        "SELECT id FROM docs{as} WHERE vector NEAR $v ORDER BY {d}x LIMIT 5",
        "SELECT id FROM docs WHERE vector NEAR $v ORDER BY x LIMIT 5",
    ),
    ("SELECT DISTINCT {d}cat AS c FROM docs{as}", "SELECT DISTINCT cat AS c FROM docs"),
    (
        "SELECT x, ROW_NUMBER() OVER (PARTITION BY {d}cat ORDER BY {d}x) AS n FROM docs{as}",
        "SELECT x, ROW_NUMBER() OVER (PARTITION BY cat ORDER BY x) AS n FROM docs",
    ),
    (
        "SELECT {d}cat, RANK() OVER (ORDER BY similarity() DESC) AS n FROM docs{as} WHERE vector NEAR $v",
        r#"SELECT cat AS "{d}cat", RANK() OVER (ORDER BY similarity() DESC) AS n FROM docs WHERE vector NEAR $v"#,
    ),
    ("SELECT COUNT({d}x) AS n FROM docs{as}", "SELECT COUNT(x) AS n FROM docs"),
    (
        "SELECT COUNT({d}x), MAX({d}x), AVG({d}x) FROM docs{as}",
        r#"SELECT COUNT(x) AS "count_{d}x", MAX(x) AS "max_{d}x", AVG(x) AS "avg_{d}x" FROM docs"#,
    ),
    (
        "SELECT MAX({d}x) AS m FROM docs{as} WHERE {d}cat = 'a' OR {d}cat = 'b'",
        "SELECT MAX(x) AS m FROM docs WHERE cat = 'a' OR cat = 'b'",
    ),
    (
        "SELECT {d}cat, COUNT(*) FROM docs{as} GROUP BY {d}cat",
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat",
    ),
    (
        "SELECT cat, COUNT(*) FROM docs{as} GROUP BY {d}cat ORDER BY cat DESC",
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat ORDER BY cat DESC",
    ),
    (
        "SELECT {d}cat, MAX({d}x) AS m FROM docs{as} GROUP BY {d}cat ORDER BY {d}cat DESC",
        "SELECT cat, MAX(x) AS m FROM docs GROUP BY cat ORDER BY cat DESC",
    ),
    (
        "SELECT {d}cat, MAX({d}x) FROM docs{as} GROUP BY {d}cat ORDER BY MAX(x) DESC",
        r#"SELECT cat, MAX(x) AS "max_{d}x" FROM docs GROUP BY cat ORDER BY MAX(x) DESC"#,
    ),
    (
        "SELECT {d}cat, SUM(x) AS s FROM docs{as} GROUP BY {d}cat HAVING SUM({d}x) > 5",
        "SELECT cat, SUM(x) AS s FROM docs GROUP BY cat HAVING SUM(x) > 5",
    ),
    (
        "SELECT {d}cat, COUNT(*), RANK() OVER (ORDER BY {d}cat) AS n FROM docs{as} GROUP BY {d}cat",
        "SELECT cat, COUNT(*), RANK() OVER (ORDER BY cat) AS n FROM docs GROUP BY cat",
    ),
    (
        "SELECT {d}cat, MAX(score) AS m FROM docs{as} WHERE vector NEAR $v GROUP BY {d}cat ORDER BY {d}cat LIMIT 5",
        r#"SELECT cat AS "{d}cat", MAX(score) AS m FROM docs WHERE vector NEAR $v GROUP BY cat ORDER BY cat LIMIT 5"#,
    ),
    (
        "SELECT DISTINCT {d}cat AS c, MAX(score) AS m FROM docs{as} WHERE vector NEAR $v GROUP BY {d}cat LIMIT 5",
        "SELECT DISTINCT cat AS c, MAX(score) AS m FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    ),
    (
        "SELECT {d}x FROM docs{as} UNION SELECT {d}x FROM docs{as} ORDER BY {d}x DESC LIMIT 3",
        r#"SELECT x AS "{d}x" FROM docs UNION SELECT x FROM docs ORDER BY x DESC LIMIT 3"#,
    ),
];

/// The group key of an aggregation is the GROUP BY column as written.
fn grouped_key_as_written(rows: Vec<Value>, key: &str) -> Vec<Value> {
    let rename = |row: Value| match row {
        Value::Object(row) => row
            .into_iter()
            .map(|(name, value)| (if name == "cat" { key.to_string() } else { name }, value))
            .collect(),
        other => other,
    };
    rows.into_iter().map(rename).collect()
}

#[test]
fn a_qualified_name_reads_as_the_bare_one_in_every_clause() {
    let (_dir, db) = fixture();
    let mut different = Vec::new();
    for (statement, bare) in STATEMENTS {
        for (side, alias) in [("d.", " d"), ("docs.", "")] {
            let sql = statement.replace("{d}", side).replace("{as}", alias);
            let bare_sql = bare.replace("{d}", side);
            let answer = published(&db, &sql);
            let mut expected = published(&db, &bare_sql);
            if statement.contains("GROUP BY") && !statement.contains("NEAR") {
                expected = grouped_key_as_written(expected, &format!("{side}cat"));
            }
            assert!(!expected.is_empty(), "test: {bare_sql} answers rows");
            if answer != expected {
                different.push(format!("{sql}\n  got  {answer:?}\n  want {expected:?}"));
            }
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
}

/// A qualifier that names no side of the statement is no qualifier: the name
/// is the payload path it spells, on every clause, as it was in 8.2.0.
#[test]
fn a_qualifier_naming_no_side_is_a_payload_path() {
    let (_dir, db) = fixture();
    let rows = |sql: &str| published(&db, sql);
    for unbound in ["zz", "docs"] {
        let none = rows(&format!("SELECT id FROM docs d WHERE {unbound}.cat = 'a'"));
        assert!(none.is_empty(), "{unbound}: {none:?}");
        let null = rows(&format!("SELECT {unbound}.cat FROM docs d LIMIT 1"));
        assert_eq!(null, [json!({ format!("{unbound}.cat"): null })]);
        let count = rows(&format!("SELECT COUNT({unbound}.x) AS n FROM docs d"));
        assert_eq!(count, [json!({ "n": 0 })]);
    }
    let nested = rows("SELECT meta.lang FROM docs d WHERE meta.lang = 'a' ORDER BY meta.lang");
    assert_eq!(nested, vec![json!({ "meta.lang": "a" }); 2]);
}

/// In a JOIN each name stays its side's: `similarity(d.vector, $v)` is the
/// FROM row's own vector in ORDER BY too.
#[test]
fn a_joins_order_by_reads_the_from_rows_own_vector() {
    let (_dir, db) = fixture();
    let ids = |sql: &str| -> Vec<u64> {
        let query = Parser::parse(sql).expect("test: parse");
        let rows: Vec<SearchResult> = db
            .execute_query(&query, &params())
            .unwrap_or_else(|e| panic!("test: {sql}: {e}"));
        rows.iter().map(|row| row.point.id).collect()
    };
    let from = "SELECT * FROM docs d JOIN docs o ON d.id = o.id ORDER BY";
    assert_eq!(
        ids(&format!("{from} similarity(d.vector, $v) ASC")),
        ids(&format!("{from} similarity(vector, $v) ASC")),
    );
    assert_eq!(
        ids(&format!("{from} similarity(d.vector, $v) ASC")),
        [5, 4, 3, 2, 1]
    );
    assert_eq!(
        ids(&format!("{from} similarity(d.emb, $v) DESC")),
        [2, 3, 1, 5, 4]
    );
}

/// A payload field named like the alias: `d.d.x` is the row's `d.x`, read
/// once on every entry point, and never its `x`.
#[test]
fn a_resolved_name_is_not_resolved_again() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: registered");
    let row = |id: u16, own: i64, nested: i64| {
        let payload = json!({ "x": own, "d": { "x": nested } });
        point(id, payload)
    };
    docs.upsert([row(1, 7, 1), row(2, 1, 7)])
        .expect("test: rows");

    let ids = |rows: Vec<SearchResult>| -> Vec<u64> { rows.iter().map(|r| r.point.id).collect() };
    let none = HashMap::new();
    let where_ = "FROM docs d WHERE d.d.x = 7";
    let query = |sql: &str| Parser::parse(sql).expect("test: parse");
    let select = query(&format!("SELECT * {where_}"));
    assert_eq!(
        ids(db.execute_query(&select, &none).expect("test: run")),
        [2]
    );
    assert_eq!(
        ids(docs.execute_query(&select, &none).expect("test: run")),
        [2]
    );
    let analyzed = db.explain_analyze_query(&select, &none).expect("test: run");
    assert_eq!(analyzed.actual_stats.expect("test: stats").actual_rows, 1);

    let max = query(&format!("SELECT MAX(d.id) AS m {where_}"));
    for answer in [
        db.execute_aggregate(&max, &none),
        docs.execute_aggregate(&max, &none),
    ] {
        assert_eq!(answer.expect("test: run")["m"], 2.0);
    }

    let union = query(&format!("SELECT * {where_} UNION SELECT * {where_}"));
    assert_eq!(
        ids(db.execute_query(&union, &none).expect("test: run")),
        [2]
    );
    assert_eq!(
        ids(docs.execute_query(&union, &none).expect("test: run")),
        [2]
    );

    let nested =
        query("SELECT * FROM docs WHERE id = (SELECT docs.id FROM docs WHERE docs.d.x = 7)");
    assert_eq!(
        ids(db.execute_query(&nested, &none).expect("test: run")),
        [2]
    );
    let joined = query("SELECT * FROM docs d JOIN docs o ON d.id = o.id WHERE d.d.x = 7");
    assert_eq!(
        ids(db.execute_query(&joined, &none).expect("test: run")),
        [2]
    );
}
