//! The `WITH` search-option reader and the executor agree: every SELECT
//! shape the reader says reads `mode` / `quality` / `ef_search` / `rerank`
//! runs a dense stream built from the options ([`Collection::index_read`]),
//! and every shape it refuses them on runs none.
//!
//! The statements run past the validator (`execute_in_query_context`), so a
//! shape the reader refuses still shows what the executor would do with it.

use std::collections::HashMap;

use serde_json::json;

use crate::collection::graph::GraphEdge;
use crate::collection::search::index_read::OPTION_READS;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::velesql::{reads_with_option, Parser};

/// Shapes the reader accepts the search options on.
const READ: [&str; 10] = [
    "SELECT * FROM k WHERE vector NEAR $v LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND cat = 'a' LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND content MATCH 'apple' LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND content MATCH 'apple' AND cat = 'a' LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND MATCH (d)-[:REL]->(x) LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND content MATCH 'apple' \
     AND MATCH (d)-[:REL]->(x) LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v ORDER BY cat LIMIT 3",
    "SELECT * FROM k WHERE similarity(vector, $v) > 0.5 LIMIT 3",
    "SELECT * FROM k WHERE similarity(vector, $v) >= 0.5 AND cat = 'a' LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND similarity(emb, $v) < 0.99 LIMIT 3",
];

/// Shapes the reader refuses them on: the exact scan, and the fused search.
const UNREAD: [&str; 8] = [
    "SELECT * FROM k WHERE similarity(vector, $v) < 0.5 LIMIT 3",
    "SELECT * FROM k WHERE similarity(emb, $v) > 0.5 LIMIT 3",
    "SELECT * FROM k WHERE NOT similarity(vector, $v) > 0.99 LIMIT 3",
    "SELECT * FROM k WHERE similarity(vector, $v) > 0.5 OR cat = 'a' LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR $v AND NOT similarity(vector, $v) > 0.99 LIMIT 3",
    "SELECT * FROM k ORDER BY similarity(vector, $v) DESC LIMIT 3",
    "SELECT * FROM k WHERE cat = 'a' ORDER BY similarity(vector, $v) DESC LIMIT 3",
    "SELECT * FROM k WHERE vector NEAR_FUSED [$v, $w] LIMIT 3",
];

fn collection(dir: &std::path::Path) -> Collection {
    let collection =
        Collection::create(dir.join("k"), 2, DistanceMetric::Cosine).expect("test: create");
    collection
        .upsert((1..=40u64).map(|id| {
            #[allow(clippy::cast_precision_loss)] // ids below 100, exact in f32
            let angle = id as f32 * 0.03;
            let cat = if id > 35 { "a" } else { "b" };
            Point::new(
                id,
                vec![angle.cos(), angle.sin()],
                Some(json!({
                    "content": "apple fruit",
                    "cat": cat,
                    "emb": [angle.sin(), angle.cos()],
                })),
            )
        }))
        .expect("test: upsert");
    for id in 1..=40u64 {
        let target = if id == 1 { 2 } else { 1 };
        collection
            .add_edge(GraphEdge::new(1000 + id, id, target, "REL").expect("test: edge"))
            .expect("test: add edge");
    }
    collection
}

/// How many times running `sql` read its options into an index read.
fn option_reads(collection: &Collection, sql: &str) -> usize {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let params = HashMap::from([
        ("v".to_string(), json!([1.0, 0.0])),
        ("w".to_string(), json!([0.0, 1.0])),
    ]);
    let ctx = collection.runtime.guard_rails.create_context();
    OPTION_READS.with(|reads| reads.set(0));
    collection
        .execute_in_query_context(&query, &params, &ctx)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    OPTION_READS.with(std::cell::Cell::get)
}

#[test]
fn every_shape_the_reader_accepts_the_search_options_on_runs_with_them() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = collection(dir.path());
    for (statements, reads) in [(&READ[..], true), (&UNREAD[..], false)] {
        for statement in statements {
            let sql = format!("{statement} WITH (rerank = true)");
            let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
            assert_eq!(
                reads_with_option(&query.select, "rerank"),
                reads,
                "the reader, on {sql}"
            );
            assert_eq!(
                option_reads(&collection, &sql) > 0,
                reads,
                "the executor, on {sql}"
            );
        }
    }
}
