//! Every shape the executor does not run is refused alike by the run and by
//! its `EXPLAIN` — same code, same words — whether or not a row is there to
//! reach the refusal; and a shape it runs is planned and run.

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;
use crate::velesql_match_core::execute_match_rows;

const PARAMS: &str = r#"{"v": [1.0, 0.0], "_collection": "docs"}"#;

/// `docs` and `other`, dimension 2: `rows` points each, no sparse vector.
fn fixture(rows: u8) -> DatabaseInner {
    let mut db = DatabaseInner::new();
    for name in ["docs", "other"] {
        db.create_collection(name, 2, "cosine")
            .expect("test: create");
        for id in 1..=rows {
            let sql = format!(
                "INSERT INTO {name} (id, vector, title, x) VALUES ({id}, $v, 'rust', {id})"
            );
            execute(&mut db, &sql, Some(PARAMS)).expect("test: insert");
        }
    }
    db
}

/// The code and text `sql` is refused with.
fn refusal(db: &mut DatabaseInner, sql: &str) -> (Option<&'static str>, String) {
    let err = execute(db, sql, Some(PARAMS)).err();
    let err = err.unwrap_or_else(|| panic!("{sql}: ran"));
    (err.code(), err.to_string())
}

/// A read this executor does not run, its core code when no engine runs it
/// (`velesql::ensure_runnable`), and words of its refusal.
const REFUSED: &[(&str, Option<&str>, &str)] = &[
    (
        "SELECT * FROM docs WHERE MATCH (docs)-[:R]->(b)",
        None,
        "Graph MATCH predicates",
    ),
    (
        "SELECT * FROM docs WHERE title MATCH 'rust'",
        None,
        "MATCH (BM25) conditions",
    ),
    (
        "SELECT * FROM docs WHERE NOT (x = 1 OR title MATCH 'rust')",
        None,
        "MATCH (BM25) conditions",
    ),
    (
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'rust'",
        None,
        "MATCH (BM25) conditions",
    ),
    (
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'rust' USING FUSION",
        None,
        "USING FUSION over a vector NEAR and a text MATCH",
    ),
    (
        "SELECT * FROM docs WHERE tags CONTAINS 'a'",
        None,
        "CONTAINS / CONTAINS_TEXT",
    ),
    (
        "SELECT COUNT(*) FROM docs WHERE title CONTAINS_TEXT 'a'",
        None,
        "CONTAINS / CONTAINS_TEXT",
    ),
    (
        "SELECT * FROM docs WHERE GEO_DISTANCE(loc, 1.0, 2.0) < 10",
        None,
        "Geospatial conditions",
    ),
    (
        "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 0.5}",
        Some("VELES-009"),
        "parse index",
    ),
    (
        "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 0.5} AND vector SPARSE_NEAR {2: 0.5}",
        Some("VELES-010"),
        "2 SPARSE_NEAR clauses",
    ),
    (
        "SELECT * FROM docs ORDER BY COUNT(*)",
        None,
        "ORDER BY aggregate",
    ),
    (
        "SELECT * FROM docs JOIN other USING (id, x)",
        Some("VELES-010"),
        "must use ON condition or USING(single_column)",
    ),
    (
        "SELECT x FROM docs GROUP BY x",
        Some("VELES-010"),
        "requires aggregation functions",
    ),
    (
        "SELECT * FROM docs WHERE x = (SELECT * FROM other)",
        Some("VELES-010"),
        "must select exactly one column",
    ),
    (
        "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE vector NEAR $v",
        None,
        "NEAR clauses over joined rows",
    ),
    (
        "SELECT * FROM docs JOIN other ON docs.id = other.id WHERE similarity(vector, $v) > 0.5",
        None,
        "threshold filters over joined rows",
    ),
    (
        "SELECT * FROM docs UNION SELECT * FROM other JOIN docs ON docs.id = other.id",
        None,
        "UNION / INTERSECT / EXCEPT operand",
    ),
    (
        "SELECT * FROM docs UNION SELECT * FROM other WHERE title MATCH 'rust'",
        None,
        "MATCH (BM25) conditions",
    ),
    (
        "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other)",
        None,
        "scalar subqueries",
    ),
    (
        "SELECT x, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY x \
         ORDER BY similarity(vector, $v)",
        None,
        "not supported over grouped rows",
    ),
    (
        "MATCH (a)-[:R*1..3]->(b) RETURN a",
        None,
        "Variable-length relationships",
    ),
    (
        "MATCH (a)-[:R]->(b) WHERE a.title MATCH 'rust' RETURN a",
        None,
        "MATCH (BM25) conditions",
    ),
    (
        "SELECT EDGES FROM docs WHERE source > 1",
        Some("VELES-010"),
        "only supports '=' operator",
    ),
];

#[test]
fn a_run_and_its_explain_refuse_a_shape_alike() {
    for rows in [0, 3] {
        let mut db = fixture(rows);
        for &(sql, code, words) in REFUSED {
            let run = refusal(&mut db, sql);
            assert_eq!(refusal(&mut db, &format!("EXPLAIN {sql}")), run, "{sql}");
            assert!(run.1.contains(words), "{rows} rows, {sql}: {}", run.1);
            assert_eq!(run.0, code, "{rows} rows, {sql}: {}", run.1);
        }
    }
}

/// `executeMatch` refuses what `executeQuery` does, by the same admission.
#[test]
fn execute_match_refuses_the_same_shapes() {
    let mut db = fixture(0);
    let matches = REFUSED.iter().filter(|(sql, ..)| sql.contains("MATCH (a)"));
    for &(sql, ..) in matches {
        let run = refusal(&mut db, sql);
        let err = execute_match_rows(&mut db, sql, Some(PARAMS), None).expect_err(sql);
        assert_eq!((err.code(), err.to_string()), run, "{sql}");
    }
}

/// A write is refused before it reads a row: by core's rule for a predicate
/// no DML evaluates, by the executor's scope for the rest.
#[test]
fn a_write_over_no_row_refuses_its_where_too() {
    let mut db = fixture(0);
    for write in ["DELETE FROM docs", "UPDATE docs SET x = $unbound"] {
        let (code, _) = refusal(&mut db, &format!("{write} WHERE title MATCH 'rust'"));
        assert_eq!(code, Some("VELES-010"), "{write}");
        let (code, text) = refusal(&mut db, &format!("{write} WHERE tags CONTAINS 'a'"));
        assert_eq!(code, None, "{write}: {text}");
        assert!(text.contains("CONTAINS"), "{write}: {text}");
    }
}

#[test]
fn let_is_refused_on_a_select_on_a_compound_and_on_a_match() {
    let mut db = fixture(0);
    for sql in [
        "LET s = 1.0 MATCH (a)-[:R]->(b) RETURN a",
        "LET s = 1.0 SELECT * FROM docs",
        "LET s = 1.0 SELECT * FROM docs UNION SELECT * FROM other",
    ] {
        let (_, text) = refusal(&mut db, sql);
        assert!(text.contains("LET bindings"), "{sql}: {text}");
    }
}

/// The controls: near each refused shape, one the executor runs.
#[test]
fn a_shape_the_executor_runs_is_planned_and_run() {
    let mut db = fixture(3);
    for sql in [
        "SELECT * FROM docs WHERE vector NEAR $v AND x > 1",
        "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $v] USING FUSION 'rrf' AND x > 1",
        "SELECT * FROM docs WHERE similarity(vector, $v) > 0.5 OR x = 1",
        "SELECT * FROM docs ORDER BY similarity(vector, $v) DESC",
        // An aggregation reads the kept points, not the sparse index.
        "SELECT COUNT(*) FROM docs WHERE vector SPARSE_NEAR {1: 0.5}",
        "SELECT x, COUNT(*) FROM docs GROUP BY x ORDER BY COUNT(*) DESC",
        "SELECT x, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY x ORDER BY similarity()",
        "SELECT * FROM docs JOIN other USING (id) WHERE docs.x > 1",
        "SELECT * FROM docs UNION SELECT * FROM other ORDER BY similarity(vector, $v)",
        "MATCH (a)-[:R]->(b) WHERE similarity(a.vector, $v) > 0.5 AND a.x = 1 RETURN a",
        "SELECT EDGES FROM docs WHERE source = 1",
    ] {
        for text in [sql.to_string(), format!("EXPLAIN {sql}")] {
            let answer = execute(&mut db, &text, Some(PARAMS));
            assert!(answer.is_ok(), "{text}: {:?}", answer.err());
        }
    }
}

/// A MATCH names its target by a parameter, and a plan binds none: without
/// one it is planned, and refused by the run with core's words, unless the
/// database holds the default `graph`.
#[test]
fn a_match_without_a_target_is_planned_and_not_run() {
    let mut db = fixture(1);
    let sql = "MATCH (a)-[:R]->(b) RETURN a";
    assert!(execute(&mut db, &format!("EXPLAIN {sql}"), None).is_ok());
    let err = execute(&mut db, sql, None).expect_err("test: no target");
    assert_eq!(err.code(), Some("VELES-010"));
    assert!(err
        .to_string()
        .contains(velesdb_core::velesql::MATCH_TARGET_MISSING));
    db.create_collection("graph", 2, "cosine")
        .expect("test: create");
    assert!(execute(&mut db, sql, None).is_ok());
}
