//! An ordered scan scores each row as the search it stands in for does.
//!
//! A `NEAR` with a non-score `ORDER BY` runs as the ordered scan, which
//! predicts the score the index search would have given each row. The
//! search reads the statement's `WITH (mode, ef_search, rerank)`; when the
//! prediction did not, a `rerank = true` search returned exact scores and
//! the ordered scan graph scores, so one row carried two scores depending on
//! its `ORDER BY`. Each case runs the same statement with and without an
//! `ORDER BY` and requires every row both return to carry the same score.
#![cfg(feature = "persistence")]

use std::collections::HashMap;

use serde_json::json;
use velesdb_core::collection::GraphSchema;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point, VelesConfig};

const DIM: usize = 8;
const POINTS: u64 = 4_000;
/// One more than the anchors the exact anchored scorer takes: the anchored
/// read runs on the index's bitmap.
const ANCHORS: u64 = 10_001;
const EMBEDDED: u64 = 400;

const WITH: [&str; 6] = [
    "",
    " WITH (rerank = true)",
    " WITH (rerank = false)",
    " WITH (mode = 'fast')",
    " WITH (mode = 'accurate', rerank = true)",
    " WITH (ef_search = 64, rerank = true)",
];

fn vector(id: u64) -> Vec<f32> {
    let mut x = id.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            f32::from(u16::try_from(x % 10_000).expect("test: below 10 000")) / 1_000.0 + 0.01
        })
        .collect()
}

fn scores(db: &Database, sql: &str) -> HashMap<u64, u32> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let params = HashMap::from([("v".to_string(), json!(vector(99_999)))]);
    db.execute_query(&query, &params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .into_iter()
        .map(|hit| (hit.point.id, hit.score.to_bits()))
        .collect()
}

/// Every row `plain` and `ordered` both return carries one score.
fn assert_one_score_per_row(db: &Database, plain: &str, ordered: &str) {
    let searched = scores(db, plain);
    let scanned = scores(db, ordered);
    let common: Vec<_> = searched
        .iter()
        .filter_map(|(id, score)| scanned.get(id).map(|other| (*id, *score, *other)))
        .collect();
    assert!(
        common.len() >= 50,
        "{ordered}: {} rows in common",
        common.len()
    );
    let differing: Vec<_> = common.iter().filter(|(_, a, b)| a != b).collect();
    assert!(
        differing.is_empty(),
        "{ordered}: {} of {} rows score differently, e.g. (id, search bits, scan bits) {:?}",
        differing.len(),
        common.len(),
        &differing[..differing.len().min(3)]
    );
}

/// [`POINTS`] rows, half of which one read may return.
fn vectors(indexed: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.search.max_results = 2_000;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Cosine)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: collection");
    if indexed {
        docs.create_index("cat").expect("test: index");
    }
    let points: Vec<Point> = (0..POINTS)
        .map(|id| {
            let cat = if id % 2 == 0 { "a" } else { "b" };
            Point::new(id, vector(id), Some(json!({"cat": cat, "idx": id})))
        })
        .collect();
    docs.upsert(points).expect("test: upsert");
    (dir, db)
}

/// Without an index on `cat` the filter is applied after the search; with
/// one, the search is restricted to the filter's bitmap.
#[test]
fn a_filtered_near_scores_a_row_alike_with_and_without_an_order() {
    for indexed in [false, true] {
        let (_dir, db) = vectors(indexed);
        for with in WITH {
            let near = "SELECT * FROM docs WHERE vector NEAR $v AND cat = 'a'";
            assert_one_score_per_row(
                &db,
                &format!("{near} LIMIT 1000{with}"),
                &format!("{near} ORDER BY idx LIMIT 1000{with}"),
            );
        }
    }
}

/// Half the points: with no `rerank` option the engine reranks a search on
/// its own only when the index holds more than twice the rows asked, which
/// an ordered scan, scoring every row at full depth, never predicts.
#[test]
fn an_unfiltered_near_scores_a_row_alike_with_and_without_an_order() {
    let (_dir, db) = vectors(false);
    for with in WITH {
        let near = "SELECT * FROM docs WHERE vector NEAR $v";
        assert_one_score_per_row(
            &db,
            &format!("{near} LIMIT 2000{with}"),
            &format!("{near} ORDER BY idx LIMIT 2000{with}"),
        );
    }
}

/// More anchors than the exact anchored scorer takes: the `NEAR` reads the
/// index restricted to the anchors' bitmap, at the statement's options.
#[test]
fn an_anchored_near_scores_a_row_alike_with_and_without_an_order() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_graph_collection_with_embeddings(
        "nodes",
        GraphSchema::schemaless(),
        DIM,
        DistanceMetric::Jaccard,
    )
    .expect("test: graph");
    let graph = db.get_graph_collection("nodes").expect("test: collection");
    let payload = json!({"kind": "row"});
    let nodes: Vec<_> = (1..=ANCHORS).map(|id| (id, &payload)).collect();
    graph.upsert_node_payloads(&nodes).expect("test: anchors");
    for id in 1..=EMBEDDED {
        graph
            .upsert_node(id, &payload, Some(vector(id)))
            .expect("test: embedding");
    }
    for with in WITH {
        let near = "SELECT * FROM nodes AS d WHERE vector NEAR $v AND MATCH (d)";
        assert_one_score_per_row(
            &db,
            &format!("{near} LIMIT 200{with}"),
            &format!("{near} ORDER BY id ASC LIMIT 200{with}"),
        );
    }
}

/// Few enough anchors to score one by one: each row carries the score the
/// `NEAR` gives it alone under the same options, ordered or not.
#[test]
fn a_near_within_few_anchors_scores_a_row_as_the_near_alone() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    db.create_graph_collection_with_embeddings(
        "nodes",
        GraphSchema::schemaless(),
        DIM,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    let graph = db.get_graph_collection("nodes").expect("test: collection");
    for id in 1..=EMBEDDED {
        graph
            .upsert_node(id, &json!({"kind": "row"}), Some(vector(id)))
            .expect("test: embedding");
    }
    for with in WITH {
        let near = "SELECT * FROM nodes AS d WHERE vector NEAR $v";
        for order in ["", " ORDER BY id ASC"] {
            assert_one_score_per_row(
                &db,
                &format!("{near} LIMIT 300{with}"),
                &format!("{near} AND MATCH (d){order} LIMIT 300{with}"),
            );
        }
    }
}
