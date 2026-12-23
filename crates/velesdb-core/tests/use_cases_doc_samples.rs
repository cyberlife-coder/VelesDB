#![cfg(feature = "persistence")]
//! The samples of `docs/guides/USE_CASES.md` that read a MATCH row, compiled
//! and run.
//!
//! The page showed two that could not work: its Rust sample read a `bindings`
//! field `SearchResult` does not have, and its Python sample read
//! `bindings['d']['title']` where the row holds `d.title`. Nothing compiled or
//! ran either one.
//!
//! The Rust sample now lives here, between two `doc-sample` markers, and the
//! page must show it line for line. The Python and TypeScript samples cannot
//! be run from this crate. What is held here is the row each one reads: the
//! query is taken from the page's block and run on a fixture, and every key
//! the block reads from a row must be on that row. The Python binding returns
//! the payload of the row `execute_query` returns, under `bindings`; the
//! TypeScript SDK's `matchQuery` returns the server's `POST
//! /collections/{name}/match` item, built from the row `match_query` returns.

use std::path::PathBuf;

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::{DistanceMetric, GraphEdge, Point};

// doc-sample:expert-finder:begin
use std::collections::HashMap;

use velesdb_core::{velesql::Parser, Database, Result};

/// The experts on the topics of the documents closest to a question, one
/// `(person, topic)` pair per row.
fn find_experts(db: &Database, question: &[f32]) -> Result<Vec<(String, String)>> {
    let Some(collection) = db.get_vector_collection("research") else {
        return Ok(Vec::new());
    };
    let query = Parser::parse(
        "MATCH (d:Document)-[:MENTIONS]->(t:Topic)<-[:IS_EXPERT_IN]-(p:Person) \
         WHERE similarity(d.embedding, $q) > 0.7 \
         RETURN p.name, t.name \
         LIMIT 10",
    )?;
    let params = HashMap::from([("q".to_string(), serde_json::json!(question))]);

    // A MATCH row comes back as a `SearchResult`: its payload holds each
    // RETURN item under the name the query gave it.
    let mut experts = Vec::new();
    for row in collection.execute_query(&query, &params)? {
        let payload = row.point.payload.unwrap_or_default();
        let person = payload["p.name"].as_str().unwrap_or_default();
        let topic = payload["t.name"].as_str().unwrap_or_default();
        println!("Expert: {person} - Topic: {topic}");
        experts.push((person.to_string(), topic.to_string()));
    }
    Ok(experts)
}
// doc-sample:expert-finder:end

const QUESTION: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
const OFF_TOPIC: [f32; 4] = [0.0, 1.0, 0.0, 0.0];

fn repo_file(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("test: {relative} is readable: {e}"))
}

/// The lines between the two markers of sample `name` in this file.
fn sample(name: &str) -> String {
    let source = repo_file("crates/velesdb-core/tests/use_cases_doc_samples.rs");
    let begin = format!("// doc-sample:{name}:begin\n");
    let end = format!("// doc-sample:{name}:end\n");
    let start = source.find(&begin).expect("test: the begin marker exists") + begin.len();
    let stop = source.find(&end).expect("test: the end marker exists");
    source[start..stop].to_string()
}

fn node(id: u64, vector: [f32; 4], label: &str, key: &str, value: &str) -> Point {
    Point::new(
        id,
        vector.to_vec(),
        Some(json!({"_labels": [label], key: value})),
    )
}

fn link(db: &Database, collection: &str, id: u64, from: u64, to: u64, label: &str) {
    let edge = GraphEdge::new(id, from, to, label).expect("test: the edge is valid");
    db.get_vector_collection(collection)
        .expect("test: the collection exists")
        .add_edge(edge)
        .expect("test: the edge is stored");
}

fn seeded(name: &str, nodes: Vec<Point>) -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: a temp dir");
    let db = Database::open(dir.path()).expect("test: the database opens");
    db.create_vector_collection(name, 4, DistanceMetric::Cosine)
        .expect("test: the collection is created");
    db.get_vector_collection(name)
        .expect("test: the collection exists")
        .upsert(nodes)
        .expect("test: the nodes are stored");
    (dir, db)
}

/// One document on the question with its topic and its expert, and one off
/// the question with another topic and another expert.
fn research() -> (TempDir, Database) {
    let (dir, db) = seeded(
        "research",
        vec![
            node(1, QUESTION, "Document", "title", "HNSW in practice"),
            node(2, OFF_TOPIC, "Document", "title", "Sourdough at home"),
            node(10, OFF_TOPIC, "Topic", "name", "Vector search"),
            node(11, OFF_TOPIC, "Topic", "name", "Baking"),
            node(20, OFF_TOPIC, "Person", "name", "Ada"),
            node(21, OFF_TOPIC, "Person", "name", "Bob"),
        ],
    );
    link(&db, "research", 1, 1, 10, "MENTIONS");
    link(&db, "research", 2, 2, 11, "MENTIONS");
    link(&db, "research", 3, 20, 10, "IS_EXPERT_IN");
    link(&db, "research", 4, 21, 11, "IS_EXPERT_IN");
    (dir, db)
}

#[test]
fn the_expert_finder_sample_returns_the_expert_of_the_matching_document() {
    let (_dir, db) = research();

    let experts = find_experts(&db, &QUESTION).expect("test: the sample runs");

    assert_eq!(
        experts,
        vec![("Ada".to_string(), "Vector search".to_string())]
    );
}

#[test]
fn the_page_shows_the_expert_finder_sample_that_runs() {
    let page = repo_file("docs/guides/USE_CASES.md");
    let shown = format!("```rust\n{}```\n", sample("expert-finder"));

    assert!(
        page.contains(&shown),
        "docs/guides/USE_CASES.md does not show the Rust sample this file compiles and runs:\n{shown}"
    );
}

/// The fenced `language` block of the use-case guide that contains `marker`.
fn page_block(language: &str, marker: &str) -> String {
    let page = repo_file("docs/guides/USE_CASES.md");
    let fence = format!("```{language}\n");
    page.split(&fence)
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .find(|block| block.contains(marker))
        .unwrap_or_else(|| panic!("test: the page has a {language} block with {marker}"))
        .to_string()
}

/// The text between the first two `delimiter`s of `block`: the query a
/// sample sends.
fn quoted(block: &str, delimiter: &str) -> String {
    block
        .split(delimiter)
        .nth(1)
        .expect("test: the block quotes a query")
        .to_string()
}

/// The keys one access reads, from the text that follows the variable:
/// `.field` and `['key']` alike, until neither follows.
fn keys_read(mut rest: &str) -> Vec<String> {
    let mut keys = Vec::new();
    loop {
        if let Some(tail) = rest.strip_prefix("['") {
            let (key, after) = tail.split_once("']").expect("test: a closed subscript");
            keys.push(key.to_string());
            rest = after;
        } else if let Some(tail) = rest.strip_prefix('.') {
            let end = tail
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(tail.len());
            keys.push(tail[..end].to_string());
            rest = &tail[end..];
        } else {
            return keys;
        }
    }
}

/// Every access of the row variable `row` in `block`, as the keys it reads.
fn accesses(block: &str, row: &str) -> Vec<Vec<String>> {
    block
        .match_indices(row)
        .filter(|(at, _)| !block[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        .map(|(at, _)| keys_read(&block[at + row.len()..]))
        .filter(|keys| !keys.is_empty())
        .collect()
}

/// Requires every row of `rows` to hold a value under every access of the
/// sample.
fn assert_reads_hold(sample: &str, rows: &[serde_json::Value], reads: &[Vec<String>]) {
    assert!(!rows.is_empty(), "{sample}: the query returns rows");
    assert!(!reads.is_empty(), "{sample}: the block reads the row");
    for row in rows {
        for keys in reads {
            let value = keys.iter().fold(row, |value, key| &value[key.as_str()]);
            assert!(
                !value.is_null(),
                "{sample} reads {keys:?}, absent from {row}"
            );
        }
    }
}

/// The row the Python sample of use case 1 reads: `docs.query(...)` returns
/// the payload of the row under `bindings`.
#[test]
fn the_python_sample_reads_keys_its_row_holds() {
    let block = page_block("python", "docs.query(");
    let (_dir, db) = seeded(
        "documents",
        vec![
            node(1, QUESTION, "Document", "title", "Qubits"),
            node(2, OFF_TOPIC, "Document", "title", "Error correction"),
        ],
    );
    link(&db, "documents", 1, 1, 2, "REFERENCES");
    let query = Parser::parse(&quoted(&block, "\"\"\"")).expect("test: the query parses");
    let params = HashMap::from([("q".to_string(), json!(QUESTION))]);

    let rows: Vec<serde_json::Value> = db
        .get_vector_collection("documents")
        .expect("test: the collection exists")
        .execute_query(&query, &params)
        .expect("test: the query runs")
        .into_iter()
        .map(|row| json!({"bindings": row.point.payload}))
        .collect();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["bindings"]["d.title"], json!("Qubits"));
    assert_eq!(rows[0]["bindings"]["_bindings"], json!({"d": 1, "ref": 2}));
    assert_reads_hold("The Python sample", &rows, &accesses(&block, "r"));
}

/// The item the TypeScript sample of use case 2 reads: the server builds it
/// from the row `match_query` returns, under these four keys.
#[test]
fn the_typescript_sample_reads_keys_its_row_holds() {
    let block = page_block("typescript", "matchQuery(");
    let (_dir, db) = seeded(
        "knowledge_graph",
        vec![
            node(1, QUESTION, "Concept", "name", "Qubit"),
            node(2, OFF_TOPIC, "Concept", "name", "Superposition"),
            node(3, OFF_TOPIC, "Concept", "name", "Interference"),
        ],
    );
    link(&db, "knowledge_graph", 1, 1, 2, "RELATED_TO");
    link(&db, "knowledge_graph", 2, 2, 3, "PART_OF");
    let query = Parser::parse(&quoted(&block, "`")).expect("test: the query parses");
    let clause = query.match_clause.expect("test: a MATCH query");
    let params = HashMap::from([("q".to_string(), json!(QUESTION))]);

    let rows: Vec<serde_json::Value> = db
        .match_query("knowledge_graph", &clause, &params, None)
        .expect("test: the query runs")
        .into_iter()
        .map(|row| {
            json!({
                "bindings": row.bindings,
                "score": row.score,
                "depth": row.depth,
                "projected": row.projected,
            })
        })
        .collect();

    let discovered: Vec<(&serde_json::Value, &serde_json::Value)> = rows
        .iter()
        .map(|row| (&row["projected"]["discovered.name"], &row["depth"]))
        .collect();
    assert_eq!(
        discovered,
        [
            (&json!("Superposition"), &json!(1)),
            (&json!("Interference"), &json!(2)),
        ]
    );
    assert_reads_hold("The TypeScript sample", &rows, &accesses(&block, "result"));
}
