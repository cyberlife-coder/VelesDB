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
//! page must show it line for line. The Python sample cannot be compiled from
//! this crate; what is held here is the row it reads: the binding returns the
//! payload of the row `execute_query` returns, under `bindings`.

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

/// The row the Python sample of use case 1 reads: `docs.query(...)` returns
/// this payload under `bindings`.
#[test]
fn a_match_row_holds_each_property_under_its_alias_and_ids_under_bindings() {
    let (_dir, db) = seeded(
        "documents",
        vec![
            node(1, QUESTION, "Document", "title", "Qubits"),
            node(2, OFF_TOPIC, "Document", "title", "Error correction"),
        ],
    );
    link(&db, "documents", 1, 1, 2, "REFERENCES");
    let query = Parser::parse(
        "MATCH (d:Document)-[:REFERENCES]->(ref:Document) \
         WHERE similarity(d.embedding, $q) > 0.75 \
         RETURN d, ref LIMIT 20",
    )
    .expect("test: the query parses");
    let params = HashMap::from([("q".to_string(), json!(QUESTION))]);

    let rows = db
        .get_vector_collection("documents")
        .expect("test: the collection exists")
        .execute_query(&query, &params)
        .expect("test: the query runs");

    assert_eq!(rows.len(), 1);
    let payload = rows[0].point.payload.clone().expect("test: a payload");
    assert_eq!(payload["d.title"], json!("Qubits"));
    assert_eq!(payload["ref.title"], json!("Error correction"));
    assert_eq!(payload["_bindings"], json!({"d": 1, "ref": 2}));
}
