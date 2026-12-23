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
    "SELECT docs.id, similarity() FROM docs JOIN other ON docs.id = other.id{}",
    "SELECT docs.id, similarity() FROM docs LEFT JOIN other ON docs.id = other.id{}",
    "SELECT docs.id, similarity() FROM docs RIGHT JOIN other ON docs.id = other.id{}",
    "SELECT docs.id, similarity() FROM docs FULL JOIN other ON docs.id = other.id{}",
    "SELECT * FROM docs FULL JOIN other ON docs.id = other.id{} ORDER BY similarity() DESC",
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
/// that WHERE is, where the predicate that breaks it reads the joined side.
#[test]
fn a_collection_handle_refuses_the_search_it_runs() {
    let params = params();
    let (_dir, db) = fixture(true);
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let self_join = "RIGHT JOIN docs AS b ON docs.id = b.id WHERE";
    let two_matches = "docs.title MATCH 'rust' AND b.title MATCH 'rust'";
    for (sql, words) in [
        (
            format!("SELECT * FROM docs {self_join} {two_matches}"),
            "2 text MATCH clauses",
        ),
        (
            format!(
                "SELECT * FROM docs {self_join} vector NEAR_FUSED [$v] AND b.title MATCH 'rust'"
            ),
            "a text MATCH AND-ed with the WHERE",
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
            format!("SELECT COUNT(*) FROM docs {self_join} {two_matches}"),
            "2 text MATCH clauses",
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

/// `docs` and `other`, four rows each with one vector and one `emb` apiece,
/// joined on `docs.k = other.id`: `docs` 4 matches no `other`, and `other` 1
/// no `docs`.
fn ranked_fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: create");
        let collection = db.get_vector_collection(name).expect("test: registered");
        let points = (1..=4_u16).map(|i| {
            let mut vector = vec![0.1; 4];
            vector[usize::from(i % 4)] = 1.0;
            let weight = f32::from(i);
            let sparse = SparseVector::new(vec![(1, weight)]);
            let payload = json!({
                "x": i, "k": i + 1, "title": if i == 3 { "go" } else { "rust" },
                "emb": [1.0, weight, 0.0, 0.0],
            });
            let sparse = BTreeMap::from([(String::new(), sparse)]);
            Point::with_sparse(u64::from(i), vector, Some(payload), Some(sparse))
        });
        collection.upsert(points).expect("test: upsert");
    }
    (dir, db)
}

/// Predicates of the FROM side `d`, each a search or a threshold.
const RANKED: &[&str] = &[
    "vector NEAR $v",
    "vector SPARSE_NEAR $s",
    "vector NEAR_FUSED [$v, $w]",
    "similarity(vector, $v) > 0.4",
    "similarity(d.emb, $v) > 0.25",
    "NOT (similarity(vector, $v) > 0.9)",
    "d.title MATCH 'rust'",
    "vector NEAR $v AND title MATCH 'rust'",
    "vector NEAR $v AND d.x > 1",
    "(similarity(vector, $v) > 0.9 OR d.x > 2)",
];

/// [`params`], its `v` at another distance from each row of
/// [`ranked_fixture`].
fn ranked_params() -> Params {
    let mut params = params();
    params.insert("v".to_string(), json!([0.5, 0.2, 0.7, 1.0]));
    params
}

/// The id and score of each row of `sql`, in order. Scores are rounded: an
/// index search and an exact scan of one row may differ in the last bits.
fn ranked(db: &Database, sql: &str) -> Vec<(u64, f32)> {
    let query = Parser::parse(sql).expect(sql);
    let rows = db.execute_query(&query, &ranked_params()).expect(sql);
    let rounded = |score: f32| (score * 1e4).round() / 1e4;
    rows.iter()
        .map(|row| (row.point.id, rounded(row.score)))
        .collect()
}

/// A search of the FROM side answers under every JOIN what it answers alone:
/// the rows it keeps that the JOIN keeps, its scores, its order, and no row a
/// joined point supplies by itself.
#[test]
fn a_search_ranks_the_joined_rows_as_it_ranks_its_collection() {
    let (_dir, db) = ranked_fixture();
    for predicate in RANKED {
        let alone = ranked(&db, &format!("SELECT * FROM docs d WHERE {predicate}"));
        assert!(!alone.is_empty(), "{predicate}");
        let matched: Vec<_> = alone.iter().copied().filter(|(id, _)| *id < 4).collect();
        for (kind, kept) in [
            ("INNER", &matched),
            ("LEFT", &alone),
            ("RIGHT", &matched),
            ("FULL", &alone),
        ] {
            let from = format!("FROM docs d {kind} JOIN other o ON d.k = o.id");
            for columns in ["*", "d.id, o.x"] {
                let sql = format!("SELECT {columns} {from} WHERE {predicate}");
                assert_eq!(&ranked(&db, &sql), kept, "{sql}");
            }
            // The first rows of the ranking, not of the join.
            let sql = format!("SELECT * {from} WHERE {predicate} LIMIT 2");
            assert_eq!(ranked(&db, &sql), kept[..2.min(kept.len())], "{sql}");
            // A predicate of the joined side holds on the joined row.
            let sql = format!("SELECT * {from} WHERE o.x > 2 AND {predicate}");
            let above: Vec<_> = matched.iter().copied().filter(|(id, _)| *id > 1).collect();
            assert_eq!(ranked(&db, &sql), above, "{sql}");
            let sql = format!("SELECT COUNT(*) {from} WHERE {predicate}");
            let query = Parser::parse(&sql).expect(&sql);
            let counted = db.execute_aggregate(&query, &ranked_params());
            assert_eq!(counted.expect(&sql)["count"], json!(kept.len()), "{sql}");
        }
    }
}

/// `similarity()` selected or sorted by is that ranking's score, under every
/// JOIN, for each predicate that computes one.
#[test]
fn a_selected_similarity_is_the_search_score_under_every_join() {
    let (_dir, db) = ranked_fixture();
    for predicate in RANKED.iter().filter(|p| !p.starts_with("d.title")) {
        let alone = ranked(&db, &format!("SELECT * FROM docs d WHERE {predicate}"));
        for kind in ["INNER", "LEFT", "RIGHT", "FULL"] {
            let outer = kind == "LEFT" || kind == "FULL";
            let kept: Vec<_> = alone.iter().filter(|(id, _)| outer || *id < 4).collect();
            let sql = format!(
                "SELECT d.id, similarity() AS s FROM docs d {kind} JOIN other o ON d.k = o.id \
                 WHERE {predicate} ORDER BY similarity() DESC"
            );
            let rows = ranked(&db, &sql);
            assert_eq!(rows.len(), kept.len(), "{sql}");
            assert!(kept.iter().all(|row| rows.contains(row)), "{sql}: {rows:?}");
            assert!(rows.windows(2).all(|w| w[0].1 >= w[1].1), "{sql}: {rows:?}");
        }
    }
}

/// `similarity()` of a joined side's field is a test of the joined row under
/// every JOIN, and ranks nothing.
#[test]
fn a_threshold_on_a_joined_side_tests_the_joined_row() {
    let (_dir, db) = ranked_fixture();
    for (kind, ids) in [
        ("INNER", &[2, 3][..]),
        ("LEFT", &[2, 3]),
        ("RIGHT", &[2, 3]),
        ("FULL", &[2, 3]),
    ] {
        // `other` 3 and 4 only: d.k = o.id is docs 2 and 3.
        let sql = format!(
            "SELECT * FROM docs d {kind} JOIN other o ON d.k = o.id \
             WHERE similarity(o.emb, [0.0, 1.0, 0.0, 0.0]) > 0.94"
        );
        let mut found: Vec<u64> = ranked(&db, &sql).iter().map(|(id, _)| *id).collect();
        found.sort_unstable();
        assert_eq!(found, ids, "{sql}");
    }
}
