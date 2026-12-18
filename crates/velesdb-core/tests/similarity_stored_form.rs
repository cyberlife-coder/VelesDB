#![cfg(feature = "persistence")]
#![allow(clippy::cast_precision_loss)] // a seeded generator's integers into f32 coordinates

//! A `similarity()` scores a row as a `NEAR` scores it: the vector in the
//! form the index stores it (unit-norm under Cosine), through the one
//! metric-to-kernel table. On a Cosine collection of vectors that are not
//! unit-norm, every explicit `similarity(vector, $v)` — an ORDER BY key, a
//! WHERE threshold, a MATCH predicate, a MATCH similarity search — gives a
//! row the same bits as the `Perfect` search, which scored the original
//! vector and so differed in the last bits.

use std::collections::HashMap;
use velesdb_core::{
    velesql::Parser, Database, DistanceMetric, Point, SearchQuality, SearchResult, VectorCollection,
};

const DIM: usize = 8;
const ROWS: u64 = 300;

/// A seeded vector of norm far from 1.
fn vector(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..DIM)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 10_000) as f32 / 997.0 - 3.0
        })
        .collect()
}

fn docs(dir: &tempfile::TempDir) -> (Database, VectorCollection) {
    let db = Database::open(dir.path()).expect("test: open");
    db.create_vector_collection("docs", DIM, DistanceMetric::Cosine)
        .expect("test: create");
    let collection = db.get_vector_collection("docs").expect("test: collection");
    let points = (0..ROWS).map(|id| Point::new(id, vector(id), Some(serde_json::json!({}))));
    collection
        .upsert(points.collect::<Vec<_>>())
        .expect("test: upsert");
    (db, collection)
}

fn bits(rows: impl IntoIterator<Item = (u64, f32)>) -> Vec<(u64, u32)> {
    rows.into_iter()
        .map(|(id, score)| (id, score.to_bits()))
        .collect()
}

fn scored(rows: &[SearchResult]) -> Vec<(u64, u32)> {
    bits(rows.iter().map(|r| (r.point.id, r.score)))
}

fn assert_same_bits(what: &str, reference: &HashMap<u64, u32>, got: &[(u64, u32)]) {
    assert!(!got.is_empty(), "{what}: no rows");
    for (id, score) in got {
        assert_eq!(
            reference.get(id),
            Some(score),
            "{what}: row {id} scored {} where NEAR scores {:?}",
            f32::from_bits(*score),
            reference.get(id).map(|b| f32::from_bits(*b)),
        );
    }
}

#[test]
fn a_similarity_scores_a_row_as_a_near_does() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let (db, collection) = docs(&dir);
    let query = vector(7_777);
    let usize_rows = usize::try_from(ROWS).expect("test: rows");
    let perfect = collection
        .search_with_quality(&query, usize_rows, SearchQuality::Perfect)
        .expect("test: perfect search");
    let reference: HashMap<u64, u32> = scored(&perfect).into_iter().collect();
    let params = HashMap::from([("v".to_string(), serde_json::json!(query))]);
    for sql in [
        "SELECT * FROM docs WHERE vector NEAR $v ORDER BY similarity(vector, $v) DESC LIMIT 5",
        "SELECT * FROM docs WHERE similarity(vector, $v) > -2 ORDER BY similarity(vector, $v) DESC LIMIT 5",
        "SELECT * FROM docs WHERE similarity(vector, $v) > -2 LIMIT 5",
    ] {
        let parsed = Parser::parse(sql).expect("test: parse");
        let rows = db.execute_query(&parsed, &params).expect(sql);
        assert_same_bits(sql, &reference, &scored(&rows));
    }
    let walk = "MATCH (d) WHERE similarity(d.vector, $v) > -2 RETURN d LIMIT 5";
    let clause = Parser::parse(walk)
        .expect("test: parse")
        .match_clause
        .expect("test: MATCH clause");
    let rows = collection.execute_match(&clause, &params).expect(walk);
    let got = bits(
        rows.iter()
            .map(|r| (r.node_id, r.score.expect("test: score"))),
    );
    assert_same_bits(walk, &reference, &got);
    let clause = Parser::parse("MATCH (d) RETURN d LIMIT 5")
        .expect("test: parse")
        .match_clause
        .expect("test: MATCH clause");
    let rows = collection
        .execute_match_with_similarity(&clause, &query, None, &params)
        .expect("test: match with similarity");
    let got = bits(
        rows.iter()
            .map(|r| (r.node_id, r.score.expect("test: score"))),
    );
    assert_same_bits("execute_match_with_similarity", &reference, &got);
}
