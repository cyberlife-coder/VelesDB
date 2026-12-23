//! The page contract of every ranked read. One that takes its candidates at
//! the one depth of `fusion::candidate_depth` is a window of one ranking on
//! every page whose `OFFSET + LIMIT` is within the candidate floor (100
//! rows): `LIMIT 5 OFFSET 5` is rows 5 to 9 of `LIMIT 10` and of `LIMIT 40`,
//! and twenty one-row pages are `LIMIT 20`. One that scores every row it can
//! return is a window of the exact ranking at any depth. Any other `NEAR`
//! walks the graph as wide as its page is deep: its rows are in the exact
//! ranking's order, but a longer page may hold one a shorter one missed.
//!
//! On these few rows a walk finds them all, so every read is a window;
//! `ranked_pages_of_an_approximate_graph.rs` holds each to its own contract
//! over a graph whose walks miss some.
#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};

use serde_json::json;
use tempfile::TempDir;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, GraphEdge, Point, StorageMode};

const DIM: usize = 8;
const ROWS: u64 = 600;

/// Every fusion a `NEAR` with a text `MATCH` takes.
const TEXT_FUSIONS: [&str; 7] = [
    "",
    "USING FUSION(strategy = 'rrf', k = 60)",
    "USING FUSION(strategy = 'weighted', vector_weight = 0.7, graph_weight = 0.3)",
    "USING FUSION(strategy = 'maximum')",
    "USING FUSION(strategy = 'average')",
    "USING FUSION(strategy = 'rsf', dense_weight = 0.6, sparse_weight = 0.4)",
    "USING FUSION(strategy = 'weighted_rrf', dense_weight = 0.6, sparse_weight = 0.4)",
];

fn small(value: u64) -> f32 {
    f32::from(u16::try_from(value).expect("test: fits"))
}

fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            small(x % 10_000) / 997.0 - 3.0
        })
        .collect()
}

/// "alpha" one to thirteen times among one to seventeen fillers: BM25 ranks
/// the rows in an order unrelated to their vectors.
fn text(id: u64) -> String {
    let times = |n: u64| usize::try_from(n).expect("test: small");
    let mut words = vec!["alpha"; times(1 + id * 7919 % 13)];
    words.extend(vec!["filler"; times(1 + id * 104_729 % 17)]);
    words.join(" ")
}

fn sparse(id: u64) -> SparseVector {
    let index = |n: u64| u32::try_from(n).expect("test: small");
    SparseVector::new(vec![
        (index(id % 7), 1.0 + small(id % 5)),
        (10 + index(id % 4), 0.5 * small(id % 3) + 0.5),
        (20, small(id * 7919 % 601) / 40.0),
    ])
}

/// [`ROWS`] rows with a vector, a sparse vector, a text and `g`, the odd
/// ones (`g = 1`) citing row 0 and one in fifteen naming row 1, stored under `mode` and opened again.
fn docs(mode: StorageMode) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: directory");
    {
        let db = Database::open(dir.path()).expect("test: create");
        db.create_vector_collection_with_options("docs", DIM, DistanceMetric::Cosine, mode)
            .expect("test: collection");
        let docs = db.get_vector_collection("docs").expect("test: docs");
        let rows = (0..ROWS).map(|id| Point {
            id,
            vector: vector(id),
            payload: Some(json!({"content": text(id), "g": id % 2})),
            sparse_vectors: Some(BTreeMap::from([(String::new(), sparse(id))])),
        });
        docs.upsert(rows.collect::<Vec<_>>()).expect("test: rows");
        for id in (1..ROWS).step_by(2) {
            docs.add_edge(GraphEdge::new(id, id, 0, "CITES").expect("test: edge"))
                .expect("test: cite");
        }
        for id in (7..ROWS).step_by(15) {
            docs.add_edge(GraphEdge::new(ROWS + id, id, 1, "NAMES").expect("test: edge"))
                .expect("test: name");
        }
        if mode == StorageMode::ProductQuantization {
            let train =
                "TRAIN QUANTIZER ON docs WITH (m=4, k=16, oversampling=2, type=pq, force=true)";
            run(&db, train, &HashMap::new());
        }
        docs.flush().expect("test: flush");
    }
    let db = Database::open(dir.path()).expect("test: open again");
    (dir, db)
}

fn params() -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("v".to_owned(), json!(vector(7_777))),
        ("w".to_owned(), json!(vector(4_242))),
        (
            "s".to_owned(),
            json!({"1": 1.0, "3": 2.0, "11": 1.5, "20": 0.7}),
        ),
    ])
}

fn run(db: &Database, sql: &str, params: &HashMap<String, serde_json::Value>) -> Vec<u64> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
    db.execute_query(&query, params)
        .unwrap_or_else(|e| panic!("execute {sql}: {e}"))
        .into_iter()
        .map(|row| row.point.id)
        .collect()
}

/// A ranked read: its WHERE, and what follows the page clause.
type Read = (String, &'static str);

/// Whether the pages of `read` are windows of one ranking; what differs, if not.
fn broken_pages(db: &Database, (condition, tail): &Read) -> Vec<String> {
    let params = params();
    let page = |window: &str| {
        let sql = format!("SELECT * FROM docs AS d WHERE {condition} {window} {tail}");
        run(db, &sql, &params)
    };
    let mut broken = Vec::new();
    let mut expect_same = |what: &str, got: Vec<u64>, expected: &[u64]| {
        if got != expected {
            broken.push(format!(
                "{condition} {tail}: {what} is {got:?}, not {expected:?}"
            ));
        }
    };
    let second = page("LIMIT 5 OFFSET 5");
    for whole in [10, 40] {
        let rows = page(&format!("LIMIT {whole}"));
        assert_eq!(rows.len(), whole, "{condition} {tail} fills LIMIT {whole}");
        let what = format!("LIMIT 5 OFFSET 5 of LIMIT {whole}");
        expect_same(&what, second.clone(), &rows[5..10]);
    }
    let singles: Vec<u64> = (0..20)
        .flat_map(|offset| page(&format!("LIMIT 1 OFFSET {offset}")))
        .collect();
    expect_same("twenty one-row pages", singles, &page("LIMIT 20"));
    broken
}

fn assert_windows_of_one_ranking(mode: StorageMode, reads: &[Read]) {
    let (_dir, db) = docs(mode);
    let broken: Vec<String> = reads.iter().flat_map(|r| broken_pages(&db, r)).collect();
    assert!(broken.is_empty(), "{mode:?}:\n{}", broken.join("\n"));
}

fn reads(conditions: &[&str], tails: &[&'static str]) -> Vec<Read> {
    conditions
        .iter()
        .flat_map(|condition| tails.iter().map(|tail| ((*condition).to_owned(), *tail)))
        .collect()
}

/// A vector search alone, filtered, or judged by a graph `MATCH` afterwards.
const SEARCHES: [&str; 3] = [
    "vector NEAR $v",
    "vector NEAR $v AND g = 1",
    "vector NEAR $v AND NOT MATCH (d)-[:CITES]->(t)",
];

/// The searches read on full-precision storage alone: a threshold, an anchor
/// set, an `OR` of a predicate and a graph `MATCH` many rows meet, then few.
const FULL_SEARCHES: [&str; 4] = [
    "vector NEAR $v AND similarity(vector, $v) > 0.1",
    "vector NEAR $v AND MATCH (d)-[:CITES]->(t)",
    "vector NEAR $v AND (g = 5 OR MATCH (d)-[:CITES]->(t))",
    "vector NEAR $v AND (g = 5 OR MATCH (d)-[:NAMES]->(t))",
];

const RERANKS: [&str; 3] = ["", "WITH (rerank = true)", "WITH (rerank = false)"];

#[test]
fn a_page_of_a_vector_search_is_a_window_of_one_ranking() {
    let all = [&SEARCHES[..], &FULL_SEARCHES[..]].concat();
    assert_windows_of_one_ranking(StorageMode::Full, &reads(&all, &RERANKS));
}

#[test]
fn a_page_of_a_quantized_vector_search_is_a_window_of_one_ranking() {
    for mode in [
        StorageMode::SQ8,
        StorageMode::Binary,
        StorageMode::RaBitQ,
        StorageMode::ProductQuantization,
    ] {
        assert_windows_of_one_ranking(mode, &reads(&SEARCHES, &RERANKS));
    }
}

#[test]
fn a_page_of_a_vector_and_text_search_is_a_window_of_one_ranking() {
    let conditions = [
        "vector NEAR $v AND content MATCH 'alpha'",
        "vector NEAR $v AND content MATCH 'alpha' AND g = 1",
        "vector NEAR $v AND content MATCH 'alpha' AND MATCH (d)-[:CITES]->(t)",
        "vector NEAR $v AND content MATCH 'alpha' AND g = 1 AND MATCH (d)-[:CITES]->(t)",
        "vector NEAR $v AND content MATCH 'alpha' AND MATCH (d)-[:CITES]->(t) \
         AND NOT MATCH (d)-[:NAMES]->(t)",
    ];
    assert_windows_of_one_ranking(StorageMode::Full, &reads(&conditions, &TEXT_FUSIONS));
}

#[test]
fn a_page_of_a_sparse_or_fused_search_is_a_window_of_one_ranking() {
    let mut all = reads(
        &["vector SPARSE_NEAR $s", "vector SPARSE_NEAR $s AND g = 1"],
        &[""],
    );
    all.extend(reads(
        &[
            "vector NEAR $v AND vector SPARSE_NEAR $s",
            "vector NEAR $v AND vector SPARSE_NEAR $s AND g = 1",
        ],
        &["", "USING FUSION(strategy = 'rsf')"],
    ));
    for fusion in ["", " USING FUSION 'average'", " USING FUSION 'maximum'"] {
        let fused = format!("vector NEAR_FUSED [$v, $w]{fusion}");
        all.push((format!("{fused} AND g = 1"), ""));
        all.push((fused, ""));
    }
    assert_windows_of_one_ranking(StorageMode::Full, &all);
}
