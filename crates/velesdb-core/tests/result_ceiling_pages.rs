#![cfg(feature = "persistence")]

//! A page is bounded like any other read (#2591): a scroll page whose
//! `batch_size` is above `search.max_results` is refused on every collection
//! type a `Database` serves, and a SELECT that holds its leading rows past
//! row `MAX_SELECT_LIMIT` (`OFFSET` plus `LIMIT`) is refused on every engine
//! — neither comes back short (`velesql_deep_pages.rs` has the pages no
//! engine cuts).

use std::collections::HashMap;
use velesdb_core::{
    Database, DistanceMetric, Error, GraphSchema, GuardRailKind, Point, StorageMode,
    VectorCollection, VelesConfig,
};

const CAP: usize = 2;

fn is_refused<T: std::fmt::Debug>(result: &velesdb_core::Result<T>) -> bool {
    matches!(
        result,
        Err(Error::GuardRail {
            kind: GuardRailKind::Capacity,
            ..
        })
    )
}

#[test]
fn a_scroll_page_above_the_ceiling_is_refused_on_every_collection_type() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let mut config = VelesConfig::default();
    config.search.max_results = CAP;
    let db = Database::open_with_config(dir.path(), config).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: vector");
    db.create_metadata_collection("meta")
        .expect("test: metadata");
    db.create_graph_collection("graph", GraphSchema::schemaless())
        .expect("test: graph");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.upsert((0..5_u64).map(|id| Point::without_payload(id, vec![1.0, 2.0])))
        .expect("test: upsert");
    let meta = db.get_metadata_collection("meta").expect("test: meta");
    let graph = db.get_graph_collection("graph").expect("test: graph");
    let above = CAP + 1;
    assert!(is_refused(&docs.scroll_batch(None, above, None)), "vector");
    assert!(
        is_refused(&meta.scroll_batch(None, above, None)),
        "metadata"
    );
    assert!(is_refused(&graph.scroll_batch(None, above, None)), "graph");
    let page = docs
        .scroll_batch(None, CAP, None)
        .expect("test: at the ceiling");
    assert_eq!(page.points.len(), CAP);
}

#[test]
fn a_page_past_the_deepest_row_is_refused() {
    let dir = tempfile::TempDir::new().expect("test: tempdir");
    let collection = VectorCollection::create(
        dir.path().join("docs"),
        "docs",
        2,
        DistanceMetric::Euclidean,
        StorageMode::Full,
    )
    .expect("test: create");
    collection
        .upsert((0..5_u64).map(|id| Point::without_payload(id, vec![1.0, 2.0])))
        .expect("test: upsert");
    let params = HashMap::new();
    for sql in [
        "SELECT * FROM docs WHERE vector NEAR [1.0, 2.0] LIMIT 10 OFFSET 99995",
        "SELECT * FROM docs ORDER BY title OFFSET 99995",
        "SELECT DISTINCT title FROM docs LIMIT 10 OFFSET 100010",
    ] {
        let error = collection
            .execute_query_str(sql, &params)
            .expect_err("test: refused");
        let message = error.to_string();
        assert!(
            message.contains("V024") && message.contains("OFFSET"),
            "{sql}: {message}"
        );
    }
    let page = collection
        .execute_query_str(
            "SELECT * FROM docs ORDER BY title LIMIT 10 OFFSET 99990",
            &params,
        )
        .expect("test: the deepest page");
    assert!(page.is_empty());
}
