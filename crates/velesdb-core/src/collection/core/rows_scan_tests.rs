//! The metadata-first `NEAR` scan over a graph's rows.

use super::*;
use crate::index::hnsw::index::IndexRowScores;

/// The metadata-first `NEAR` scan reads only the nodes that store an
/// embedding: it used to score a payload-only node's empty vector, and the
/// cosine kernel's length assertion panicked.
#[test]
fn the_metadata_first_near_scan_skips_nodes_without_an_embedding() {
    let (_dir, graph) = graph(Some(2));
    graph
        .upsert([
            Point::metadata_only(1, json!({"name": "x"})),
            Point::new(3, vec![1.0, 0.0], Some(json!({"name": "x"}))),
        ])
        .expect("test: upsert");
    let ranked = graph
        .scan_and_score_by_vector(&name_is("x"), &[1.0, 0.0], 5, IndexRowScores::Arena)
        .expect("test: read");
    let ids: Vec<u64> = ranked.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, vec![3]);
}
