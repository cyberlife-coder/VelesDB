//! An anchored `NEAR` row carries the score of its stored vector, whatever the
//! number of graph anchors, unembedded nodes included, that selects its read.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use velesdb_core::{collection::GraphSchema, velesql::Parser, Database, DistanceMetric};

fn ranked(db: &Database, key: &str, n: usize, extra: &str) -> Vec<(u64, u32)> {
    let sql = format!("SELECT * FROM nodes AS d WHERE vector NEAR [1,0] AND MATCH (d) {extra} ORDER BY {key} LIMIT {n}");
    let query = Parser::parse(&sql).expect("select");
    db.execute_query(&query, &HashMap::new())
        .expect("ranking")
        .into_iter()
        .map(|hit| (hit.point.id, hit.score.to_bits()))
        .collect()
}

fn graph_at_exact_boundary() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("database directory");
    let db = Database::open(dir.path()).expect("database");
    db.create_graph_collection_with_embeddings(
        "nodes",
        GraphSchema::schemaless(),
        2,
        DistanceMetric::Jaccard,
    )
    .expect("graph");
    let graph = db.get_graph_collection("nodes").expect("collection");
    let payload = serde_json::json!({"kind":"row"});
    let nodes: Vec<_> = (1..=10_000).map(|id| (id, &payload)).collect();
    graph
        .upsert_node_payloads(&nodes)
        .expect("anchors with and without a vector");
    for id in 1..=128 {
        let x = match id {
            1 => 1e-9,
            2 => 1e-8,
            _ => 0.0,
        };
        graph
            .upsert_node(id, &payload, Some(vec![x, 0.0]))
            .expect("embedding");
    }
    (dir, db)
}

#[test]
fn an_anchored_row_keeps_its_score_on_both_sides_of_ten_thousand_anchors() {
    let (_dir, db) = graph_at_exact_boundary();
    let graph = db.get_graph_collection("nodes").expect("collection");
    let payload = serde_json::json!({"kind":"row"});
    let tight = ranked(&db, "similarity() DESC", 3, "");
    let direct = [(2, 1e-8_f32.to_bits()), (1, 1e-9_f32.to_bits()), (3, 0)];
    assert_eq!(
        tight, direct,
        "the 10 000 anchors are scored on their stored vectors"
    );
    assert_eq!(ranked(&db, "similarity() DESC, id ASC", 3, ""), direct);
    graph
        .upsert_node_payloads(&[(10_001, &payload)])
        .expect("one additional, graph-only anchor");
    let walked = ranked(&db, "similarity() DESC", 3, "");
    assert_eq!(
        walked, direct,
        "one anchor more moves the read to the bitmap walk, whose rows their stored vectors score too"
    );
    assert_eq!(ranked(&db, "similarity() DESC, id ASC", 3, ""), walked);
    assert_eq!(
        ranked(&db, "similarity(vector,[1,0]) DESC", 1, ""),
        direct[..1]
    );
    let wide = u64::from(u32::MAX) + 17;
    graph
        .upsert_node(wide, &payload, Some(vec![5e-9, 0.0]))
        .expect("u64 anchor");
    assert_eq!(
        ranked(
            &db,
            "similarity() DESC, id ASC",
            1,
            &format!("AND id = {wide}")
        ),
        [(wide, 5e-9_f32.to_bits())],
        "an admitted u64 anchor outside the native bitmap keeps its original score"
    );
}

/// A row whose written vector is not its stored form: the Cosine graph keeps
/// it normalized.
fn written(id: u16) -> Vec<f32> {
    vec![
        0.001 * f32::from(id),
        1.0,
        f32::from(id * 37 % 101) / 101.0,
        f32::from(id * 53 % 97) / 97.0,
    ]
}

fn cosine_page(db: &Database, key: &str) -> Vec<(u64, u32)> {
    let sql = format!(
        "SELECT * FROM nodes AS d WHERE vector NEAR [0.3,1,0.5,0.2] AND MATCH (d) \
         ORDER BY {key} LIMIT 128"
    );
    let query = Parser::parse(&sql).expect("select");
    db.execute_query(&query, &HashMap::new())
        .expect("ranking")
        .into_iter()
        .map(|hit| (hit.point.id, hit.score.to_bits()))
        .collect()
}

/// Up to ten thousand anchors are scored one by one from storage, more are
/// read by the index's bitmap walk. Under Cosine storage holds the vector as
/// written and the index its normalized form: both reads score the stored
/// form, under the bare key and under a compound one.
#[test]
fn an_anchored_cosine_row_keeps_its_score_on_both_sides_of_ten_thousand_anchors() {
    let dir = tempfile::tempdir().expect("database directory");
    let db = Database::open(dir.path()).expect("database");
    db.create_graph_collection_with_embeddings(
        "nodes",
        GraphSchema::schemaless(),
        4,
        DistanceMetric::Cosine,
    )
    .expect("graph");
    let graph = db.get_graph_collection("nodes").expect("collection");
    let payload = serde_json::json!({"kind":"row"});
    let nodes: Vec<_> = (1..=10_000).map(|id| (id, &payload)).collect();
    graph.upsert_node_payloads(&nodes).expect("anchors");
    for id in 1..=128_u16 {
        graph
            .upsert_node(u64::from(id), &payload, Some(written(id)))
            .expect("embedding");
    }
    let keys = ["similarity() DESC", "similarity() DESC, id ASC"];
    let one_by_one = cosine_page(&db, keys[0]);
    assert_eq!(one_by_one.len(), 128);
    assert_eq!(cosine_page(&db, keys[1]), one_by_one);
    graph
        .upsert_node_payloads(&[(10_001, &payload)])
        .expect("one additional, graph-only anchor");
    for key in keys {
        assert_eq!(cosine_page(&db, key), one_by_one, "{key}");
    }
}
