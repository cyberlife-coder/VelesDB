//! `EXPLAIN` refuses exactly the statements a run refuses for their shape,
//! with the same code and words, whatever the collections hold; what a run
//! refuses for a value or a state, `EXPLAIN` plans (`VELESQL_SPEC`, EXPLAIN).
//!
//! The statements are generated: every pair of the WHERE predicates below,
//! joined by `AND` and `OR`, plain and negated, under every SELECT form and
//! over a JOIN.
#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::json;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point, Result};

type Params = HashMap<String, serde_json::Value>;

const PREDICATES: &[&str] = &[
    "docs.x > 1",
    "vector NEAR $v",
    "vector SPARSE_NEAR $s",
    "vector NEAR_FUSED [$v, $w]",
    "similarity(vector, $v) > 0.1",
    "title MATCH 'rust'",
];

/// What a predicate of a JOIN reads beside [`PREDICATES`].
const JOINED: &[&str] = &["other.title MATCH 'rust'", "none.title MATCH 'rust'"];

const FORMS: &[&str] = &[
    "SELECT * FROM docs{}",
    "SELECT COUNT(*) FROM docs{}",
    "SELECT cat FROM docs{} GROUP BY cat",
    "LET k = 1.0 SELECT * FROM docs{} ORDER BY k DESC",
    "SELECT * FROM other UNION SELECT * FROM docs{}",
    "SELECT * FROM other WHERE x = (SELECT x FROM docs{} LIMIT 1)",
];

const JOINS: &[&str] = &[
    "SELECT * FROM docs JOIN other ON docs.id = other.id{}",
    "LET k = 1.0 SELECT * FROM docs LEFT JOIN other ON docs.id = other.id{}",
    "SELECT * FROM docs RIGHT JOIN other ON docs.id = other.id{}",
    "SELECT docs.cat FROM docs JOIN other ON docs.id = other.id{} GROUP BY docs.cat",
];

/// Reads refused for their shape by a rule no predicate above breaks.
const SHAPES: &[&str] = &[
    "SELECT * FROM docs JOIN other USING (id, x)",
    "SELECT * FROM docs WHERE x = (SELECT * FROM other)",
    "SELECT * FROM docs WHERE x = (SELECT COUNT(*), MAX(x) FROM other)",
    "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other GROUP BY cat)",
    "LET k = 1.0 MATCH (a)-[:R]->(b) RETURN a",
    "MATCH (a)-[r:R]->(b) WHERE r.title MATCH 'rust' RETURN a",
    "MATCH (a)-[r:R]->(b@other) WHERE b.title MATCH 'rust' RETURN a",
    "SELECT EDGES FROM docs WHERE source > 1",
    "SELECT EDGES FROM docs WHERE source = 1 OR target = 2",
    "SELECT EDGES FROM docs WHERE label = 1",
];

/// Reads a run refuses for a value or for what a collection holds, and the
/// code of the refusal, over [`fixture`]'s rows: `EXPLAIN` plans each.
const RUN_ONLY: &[(&str, &str)] = &[
    ("SELECT * FROM docs WHERE x = $unbound", "VELES-038"),
    (
        "SELECT * FROM docs WHERE vector NEAR [0.1, 0.2]",
        "VELES-004",
    ),
    ("SELECT * FROM meta WHERE vector NEAR $v", "VELES-015"),
    (
        "SELECT * FROM meta WHERE vector SPARSE_NEAR $s",
        "VELES-009",
    ),
    (
        "SELECT * FROM docs WHERE x = (SELECT x FROM other)",
        "VELES-010",
    ),
    (
        "SELECT cat, COUNT(*) FROM docs GROUP BY cat \
         HAVING COUNT(*) > (SELECT cat FROM other LIMIT 1)",
        "VELES-010",
    ),
];

fn fixture(rows: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_metadata_collection("meta").expect("test: meta");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        if rows {
            fill(&db, name).expect("test: rows");
        }
    }
    (dir, db)
}

fn fill(db: &Database, name: &str) -> Result<()> {
    let collection = db.get_vector_collection(name).expect("test: registered");
    collection.upsert((1..=3_u64).map(|id| {
        let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(1, 0.5)]))]);
        let payload = json!({"cat": "a", "x": id, "title": "rust"});
        Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], Some(payload), Some(sparse))
    }))?;
    collection.add_edge(GraphEdge::new(1, 1, 2, "R")?)
}

fn params() -> Params {
    HashMap::from([
        ("v".to_string(), json!([0.1, 0.2, 0.3, 0.4])),
        ("w".to_string(), json!([0.2, 0.4, 0.0, 0.1])),
        ("s".to_string(), json!({"1": 0.5})),
        ("_collection".to_string(), json!("docs")),
    ])
}

/// The code and words `answer` is refused with.
fn refusal<T>(answer: Result<T>) -> Option<(&'static str, String)> {
    answer.err().map(|e| (e.code(), e.to_string()))
}

/// The WHERE clauses holding each pair of `predicates`.
fn clauses(predicates: &[&str]) -> Vec<String> {
    let mut clauses = vec![String::new()];
    for left in predicates {
        clauses.push(format!(" WHERE {left}"));
        clauses.push(format!(" WHERE NOT ({left})"));
        for right in predicates {
            for shape in ["{l} AND {r}", "{l} OR {r}", "{l} AND NOT ({r})"] {
                let clause = shape.replace("{l}", left).replace("{r}", right);
                clauses.push(format!(" WHERE {clause}"));
            }
        }
    }
    clauses
}

fn statements() -> Vec<String> {
    let joined: Vec<&str> = PREDICATES.iter().chain(JOINED).copied().collect();
    let fill = |forms: &[&str], clauses: Vec<String>| -> Vec<String> {
        clauses
            .iter()
            .flat_map(|clause| forms.iter().map(move |form| form.replace("{}", clause)))
            .collect()
    };
    let mut all = fill(FORMS, clauses(PREDICATES));
    all.extend(fill(JOINS, clauses(&joined)));
    all.extend(SHAPES.iter().map(ToString::to_string));
    all
}

/// The refusals of a run that read a state of [`fixture`]'s collections: an
/// empty one holds no sparse index.
const STATE: &str = "VELES-009";

#[test]
fn explain_refuses_a_shape_exactly_when_the_run_does() {
    let params = params();
    let databases = [fixture(true), fixture(false)];
    let mut words = BTreeSet::new();
    for sql in statements() {
        let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        for (_dir, db) in &databases {
            let run = refusal(db.execute_statement(&query, &params));
            let run_analyzed = refusal(db.explain_analyze_query(&query, &params));
            assert_eq!(run_analyzed, run, "EXPLAIN ANALYZE of {sql}");
            let planned = refusal(db.explain_query_with_params(&query, &params));
            let shape = run.filter(|(code, _)| *code != STATE);
            assert_eq!(planned, shape, "EXPLAIN of {sql}");
            words.extend(shape.map(|(_, text)| text));
        }
    }
    // The table reaches the rules it is written for.
    assert!(words.len() > 15, "{words:#?}");
}

#[test]
fn a_shape_is_refused_whatever_the_collections_hold() {
    let params = params();
    for (_dir, db) in [fixture(true), fixture(false)] {
        for sql in SHAPES {
            let query = Parser::parse(sql).expect(sql);
            let refused = refusal(db.execute_statement(&query, &params));
            assert_eq!(refused.map(|(code, _)| code), Some("VELES-010"), "{sql}");
        }
    }
}

#[test]
fn a_value_or_a_state_is_refused_by_the_run_alone() {
    let params = params();
    let (_dir, db) = fixture(true);
    for (sql, code) in RUN_ONLY {
        let query = Parser::parse(sql).expect(sql);
        let run = refusal(db.execute_statement(&query, &params));
        assert_eq!(run.map(|(code, _)| code), Some(*code), "{sql}");
        let planned = refusal(db.explain_query_with_params(&query, &params));
        assert_eq!(planned, None, "EXPLAIN of {sql}");
    }
}

/// A collection handle knows no other collection: it reads its own rows
/// under the whole WHERE of a statement with a JOIN, so it refuses the search
/// that WHERE is, where the base read of a RIGHT JOIN searches nothing.
#[test]
fn a_collection_handle_refuses_the_search_it_runs() {
    let params = params();
    let (_dir, db) = fixture(true);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let self_join = "RIGHT JOIN docs AS b ON docs.id = b.id WHERE vector SPARSE_NEAR $s";
    for (sql, words) in [
        (
            format!("SELECT * FROM docs {self_join} OR vector SPARSE_NEAR $s"),
            "2 SPARSE_NEAR clauses",
        ),
        (
            format!("LET k = 1.0 SELECT * FROM docs {self_join}"),
            "LET bindings are not supported with SPARSE_NEAR",
        ),
    ] {
        let query = Parser::parse(&sql).expect(&sql);
        assert_eq!(refusal(db.execute_query(&query, &params)), None, "{sql}");
        let refused = refusal(docs.execute_query(&query, &params));
        assert!(
            refused.is_some_and(|(_, text)| text.contains(words)),
            "{sql}"
        );
    }
    for (sql, words) in [
        (
            format!("SELECT COUNT(*) FROM docs {self_join} OR vector SPARSE_NEAR $s"),
            "2 SPARSE_NEAR clauses",
        ),
        (
            "SELECT COUNT(*) FROM docs JOIN other USING (id, x)".to_string(),
            "USING(single_column)",
        ),
        (
            "SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id WHERE z.title MATCH 'a'"
                .to_string(),
            "'z' names no side",
        ),
    ] {
        let query = Parser::parse(&sql).expect(&sql);
        let refused = refusal(docs.execute_aggregate(&query, &params));
        assert!(
            refused.is_some_and(|(_, text)| text.contains(words)),
            "{sql}"
        );
    }
    let edges = Parser::parse("SELECT EDGES FROM docs WHERE label != 'R'").expect("test: edges");
    let refused = refusal(docs.execute_query(&edges, &params));
    assert!(refused.is_some_and(|(_, text)| text.contains("only supports '=' operator")));
}
