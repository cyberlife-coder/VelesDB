//! Tests for batch and multi-query search methods.

#![cfg(all(test, feature = "persistence"))]

use crate::collection::types::Collection;
use crate::filter::{Condition, Filter};
use crate::test_fixtures::fixtures::{make_point_with_payload, setup_collection};

/// Helper: create a collection with 6 test points spanning the unit hypercube.
fn setup_batch_collection() -> (tempfile::TempDir, Collection) {
    let points = vec![
        make_point_with_payload(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
            serde_json::json!({ "category": "tech" }),
        ),
        make_point_with_payload(
            2,
            vec![0.0, 1.0, 0.0, 0.0],
            serde_json::json!({ "category": "sports" }),
        ),
        make_point_with_payload(
            3,
            vec![0.7, 0.7, 0.0, 0.0],
            serde_json::json!({ "category": "tech" }),
        ),
        make_point_with_payload(
            4,
            vec![0.0, 0.0, 1.0, 0.0],
            serde_json::json!({ "category": "music" }),
        ),
        make_point_with_payload(
            5,
            vec![0.5, 0.5, 0.5, 0.5],
            serde_json::json!({ "category": "tech" }),
        ),
        make_point_with_payload(
            6,
            vec![0.9, 0.1, 0.0, 0.0],
            serde_json::json!({ "category": "sports" }),
        ),
    ];
    let (dir, col) = setup_collection(4);
    col.upsert(points).expect("test: upsert");
    (dir, col)
}

// -----------------------------------------------------------------------
// search_batch_parallel
// -----------------------------------------------------------------------

#[test]
fn test_batch_parallel_two_queries_returns_per_query_results() {
    let (_dir, col) = setup_batch_collection();

    let q1: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0];
    let q2: Vec<f32> = vec![0.0, 1.0, 0.0, 0.0];
    let queries: Vec<&[f32]> = vec![&q1, &q2];

    let results = col
        .search_batch_parallel(&queries, 3)
        .expect("batch search");

    assert_eq!(results.len(), 2, "one result set per query");
    assert!(!results[0].is_empty(), "first query should have results");
    assert!(!results[1].is_empty(), "second query should have results");

    // First query is close to point 1 ([1,0,0,0]).
    assert_eq!(results[0][0].point.id, 1, "q1 best match should be id=1");
    // Second query is close to point 2 ([0,1,0,0]).
    assert_eq!(results[1][0].point.id, 2, "q2 best match should be id=2");
}

// -----------------------------------------------------------------------
// search_batch_with_filters — per-query filters
// -----------------------------------------------------------------------

#[test]
fn test_batch_with_filters_applies_distinct_filter_per_query() {
    let (_dir, col) = setup_batch_collection();

    let q1: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0];
    let q2: Vec<f32> = vec![0.0, 1.0, 0.0, 0.0];
    let queries: Vec<&[f32]> = vec![&q1, &q2];

    let filter_tech = Some(Filter::new(Condition::eq("category", "tech")));
    let filter_sports = Some(Filter::new(Condition::eq("category", "sports")));
    let filters = vec![filter_tech, filter_sports];

    let results = col
        .search_batch_with_filters(&queries, 5, &filters)
        .expect("batch with filters");

    assert_eq!(results.len(), 2);

    // All q1 results should be category=tech.
    for r in &results[0] {
        let cat = r.point.payload.as_ref().and_then(|p| p.get("category"));
        assert_eq!(cat.and_then(|v| v.as_str()), Some("tech"));
    }
    // All q2 results should be category=sports.
    for r in &results[1] {
        let cat = r.point.payload.as_ref().and_then(|p| p.get("category"));
        assert_eq!(cat.and_then(|v| v.as_str()), Some("sports"));
    }
}

// -----------------------------------------------------------------------
// search_batch_with_filters — mismatched lengths
// -----------------------------------------------------------------------

#[test]
fn test_batch_with_filters_rejects_mismatched_lengths() {
    let (_dir, col) = setup_batch_collection();

    let q1: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0];
    let queries: Vec<&[f32]> = vec![&q1];
    let filters = vec![None, None]; // 2 filters for 1 query

    let result = col.search_batch_with_filters(&queries, 5, &filters);
    assert!(result.is_err(), "should reject mismatched lengths");
}

// -----------------------------------------------------------------------
// Batch search on empty collection
// -----------------------------------------------------------------------

#[test]
fn test_batch_parallel_empty_collection_returns_empty_vecs() {
    let (_dir, col) = setup_collection(4);

    let q: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0];
    let queries: Vec<&[f32]> = vec![&q];

    let results = col
        .search_batch_parallel(&queries, 5)
        .expect("batch search on empty");

    assert_eq!(results.len(), 1);
    assert!(
        results[0].is_empty(),
        "empty collection should return no hits"
    );
}

// -----------------------------------------------------------------------
// Dimension mismatch
// -----------------------------------------------------------------------

#[test]
fn test_batch_parallel_rejects_wrong_dimension() {
    let (_dir, col) = setup_batch_collection();

    let bad_q: Vec<f32> = vec![1.0, 0.0]; // dim=2, expected=4
    let queries: Vec<&[f32]> = vec![&bad_q];

    let result = col.search_batch_parallel(&queries, 3);
    assert!(result.is_err(), "should reject wrong dimension");
}

// -----------------------------------------------------------------------
// Per-query top_k: separate calls with different k values (#419)
// -----------------------------------------------------------------------

#[test]
fn test_batch_with_filters_respects_per_call_k() {
    let (_dir, col) = setup_batch_collection();

    let q1: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0];
    let q2: Vec<f32> = vec![0.0, 1.0, 0.0, 0.0];

    // Call with k=2: both queries truncated to 2 results.
    let results_k2 = col
        .search_batch_with_filters(&[&q1, &q2], 2, &[None, None])
        .expect("batch k=2");
    assert!(results_k2[0].len() <= 2, "q1 should have at most 2 results");
    assert!(results_k2[1].len() <= 2, "q2 should have at most 2 results");

    // Call with k=5: both queries can return up to 5 (collection has 6 points).
    let results_k5 = col
        .search_batch_with_filters(&[&q1, &q2], 5, &[None, None])
        .expect("batch k=5");
    assert!(
        results_k5[0].len() > results_k2[0].len(),
        "k=5 should return more results than k=2"
    );
}

// -----------------------------------------------------------------------
// Regression (#2102): multi-query fusion on a distance metric must rank
// the NEAREST documents first. Pre-fix, score-level strategies fused raw
// Euclidean distances as if higher were better and returned the farthest.
// -----------------------------------------------------------------------

fn setup_euclidean_collection() -> (tempfile::TempDir, Collection) {
    use crate::distance::DistanceMetric;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = Collection::create(
        std::path::PathBuf::from(dir.path()),
        2,
        DistanceMetric::Euclidean,
    )
    .expect("test: collection");
    col.upsert(vec![
        make_point_with_payload(1, vec![0.1, 0.0], serde_json::json!({})),
        make_point_with_payload(2, vec![5.0, 0.0], serde_json::json!({})),
        make_point_with_payload(3, vec![9.0, 0.0], serde_json::json!({})),
    ])
    .expect("test: upsert");
    (dir, col)
}

#[test]
fn test_multi_query_euclidean_maximum_ranks_nearest_first() {
    let (_dir, col) = setup_euclidean_collection();
    let q1: Vec<f32> = vec![0.0, 0.0];
    let q2: Vec<f32> = vec![0.2, 0.0];
    let queries: Vec<&[f32]> = vec![&q1, &q2];

    let results = col
        .multi_query_search(&queries, 3, crate::fusion::FusionStrategy::Maximum, None)
        .expect("test: multi query");

    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert_eq!(
        ids,
        vec![1, 2, 3],
        "nearest-first order for Euclidean fusion, got scores {:?}",
        results.iter().map(|r| r.score).collect::<Vec<_>>()
    );
    // "Best" per doc across queries is its SMALLEST distance, in metric units.
    assert!(
        (results[0].score - 0.1).abs() < 1e-5,
        "doc1 best distance is 0.1 from both queries, got {}",
        results[0].score
    );
}

#[test]
fn test_multi_query_euclidean_average_ranks_nearest_first() {
    let (_dir, col) = setup_euclidean_collection();
    let q1: Vec<f32> = vec![0.0, 0.0];
    let queries: Vec<&[f32]> = vec![&q1];

    let results = col
        .multi_query_search(&queries, 3, crate::fusion::FusionStrategy::Average, None)
        .expect("test: multi query");

    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, vec![1, 2, 3], "ascending average distance");
    assert!(
        results.windows(2).all(|w| w[0].score <= w[1].score),
        "scores must ascend in metric units: {:?}",
        results.iter().map(|r| r.score).collect::<Vec<_>>()
    );
}

/// GIVEN 10 050 points, every one of them passing the filter, searched
///       exactly (`SearchQuality::Perfect`, so the index's approximation plays
///       no part)
/// WHEN a filtered search, then a filtered fusion, asks for 10 040
/// THEN each returns 10 040: the filter's oversampling ceiling (10 000
///      candidates) bounds the extra candidates, never the points asked for.
#[test]
fn test_filtered_search_deeper_than_the_oversampling_ceiling_is_filled() {
    use crate::distance::DistanceMetric;
    const POINTS: u64 = 10_050;
    const WANTED: usize = 10_040;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = Collection::create(
        std::path::PathBuf::from(dir.path()),
        2,
        DistanceMetric::Euclidean,
    )
    .expect("test: collection");
    col.upsert(
        (1..=POINTS)
            .map(|id| {
                let x = f32::from(u16::try_from(id).expect("test: id fits u16"));
                make_point_with_payload(id, vec![x, 0.0], serde_json::json!({ "kind": "any" }))
            })
            .collect::<Vec<_>>(),
    )
    .expect("test: upsert");
    col.set_runtime_search_quality(crate::SearchQuality::Perfect);
    let all = Filter::new(Condition::Eq {
        field: "kind".to_string(),
        value: serde_json::json!("any"),
    });
    let query = [0.0_f32, 0.0];

    let searched = col
        .search_with_filter(&query, WANTED, &all)
        .expect("test: filtered search");
    assert_eq!(searched.len(), WANTED, "search_with_filter");

    let fused = col
        .multi_query_search(
            &[&query],
            WANTED,
            crate::fusion::FusionStrategy::RRF { k: 60 },
            Some(&all),
        )
        .expect("test: filtered fusion");
    assert_eq!(fused.len(), WANTED, "multi_query_search");
}

/// The collections that store no vector — a metadata collection, and a graph
/// created without embeddings (dimension 0) — refuse every batch and fused
/// search with `SearchNotSupported` (VELES-015), as the single search does,
/// instead of a `DimensionMismatch` "expected 0".
#[test]
fn a_collection_without_vectors_refuses_every_batch_search() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let metadata = Collection::create_metadata_only(dir.path().join("tags"), "tags")
        .expect("test: metadata collection");
    let graph = Collection::create_graph_collection(
        dir.path().join("kg"),
        "kg",
        crate::collection::graph::GraphSchema::schemaless(),
        None,
        crate::DistanceMetric::Cosine,
    )
    .expect("test: graph without embeddings");
    let query = [1.0_f32, 0.0];
    for (name, col) in [("tags", &metadata), ("kg", &graph)] {
        let refusals = [
            ("search", col.search(&query, 3).err()),
            ("batch", col.search_batch_parallel(&[&query], 3).err()),
            (
                "filtered batch",
                col.search_batch_with_filters(&[&query], 3, &[None]).err(),
            ),
            (
                "fused",
                col.multi_query_search(
                    &[&query],
                    3,
                    crate::fusion::FusionStrategy::RRF { k: 60 },
                    None,
                )
                .err(),
            ),
        ];
        for (path, err) in refusals {
            let err = err.unwrap_or_else(|| panic!("test: {name} {path} must refuse"));
            assert!(
                matches!(err, crate::error::Error::SearchNotSupported(ref n) if n == name),
                "{name} {path}: {err:?}"
            );
        }
    }
}

/// A filtered batch judges its filters on the candidates it reads, at one
/// depth for every page within the candidate floor: the one row a filter
/// matches, 150th by distance, is found at `k = 1` as at `k = 50`.
#[test]
fn a_filtered_batch_reads_one_depth_for_every_small_page() {
    let (_dir, col) = setup_collection(2);
    col.upsert((0..300_u16).map(|id| {
        let angle = f32::from(id) * 0.01;
        let category = if id == 150 { "rare" } else { "common" };
        make_point_with_payload(
            u64::from(id),
            vec![angle.cos(), angle.sin()],
            serde_json::json!({ "category": category }),
        )
    }))
    .expect("test: upsert");
    let rare = Filter::new(Condition::eq("category", "rare"));
    let query: [f32; 2] = [1.0, 0.0];

    for k in [1, 50] {
        let found = col
            .search_batch_with_filters(&[&query], k, &[Some(rare.clone())])
            .expect("test: filtered batch");
        let ids: Vec<u64> = found[0].iter().map(|r| r.point.id).collect();
        assert_eq!(ids, [150], "k = {k}");
    }
}
