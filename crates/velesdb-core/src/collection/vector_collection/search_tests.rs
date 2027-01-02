//! Tests for `VectorCollection` search methods.

use std::collections::HashMap;

use serde_json::json;
use tempfile::TempDir;

use crate::distance::DistanceMetric;
use crate::filter::{Condition, Filter};
use crate::point::Point;
use crate::quantization::StorageMode;
use crate::VectorCollection;

/// Creates a 4-dim `VectorCollection` backed by a temporary directory.
fn create_test_vc() -> (VectorCollection, TempDir) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_coll");
    let coll = VectorCollection::create(path, "test", 4, DistanceMetric::Cosine, StorageMode::Full)
        .unwrap();
    (coll, dir)
}

/// Inserts five orthogonal-ish points with text payloads.
fn seed_points(coll: &VectorCollection) {
    let points = vec![
        Point::new(
            1,
            vec![1.0, 0.0, 0.0, 0.0],
            Some(json!({"text": "hello world", "cat": "a"})),
        ),
        Point::new(
            2,
            vec![0.0, 1.0, 0.0, 0.0],
            Some(json!({"text": "foo bar", "cat": "b"})),
        ),
        Point::new(
            3,
            vec![0.0, 0.0, 1.0, 0.0],
            Some(json!({"text": "hello foo", "cat": "a"})),
        ),
        Point::new(
            4,
            vec![0.0, 0.0, 0.0, 1.0],
            Some(json!({"text": "baz qux", "cat": "b"})),
        ),
        Point::new(
            5,
            vec![1.0, 1.0, 0.0, 0.0],
            Some(json!({"text": "hello bar", "cat": "a"})),
        ),
    ];
    coll.upsert(points).unwrap();
}

// ─── search() ────────────────────────────────────────────────────────────────

#[test]
fn test_search_returns_k_nearest() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.search(&[1.0, 0.0, 0.0, 0.0], 3).unwrap();

    assert_eq!(results.len(), 3);
    // The exact match (id=1) should be the closest result.
    assert_eq!(results[0].point.id, 1);
}

#[test]
fn test_search_empty_collection() {
    let (coll, _dir) = create_test_vc();

    let results = coll.search(&[1.0, 0.0, 0.0, 0.0], 5).unwrap();

    assert!(results.is_empty());
}

#[test]
fn test_search_k_exceeds_collection_size() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.search(&[1.0, 0.0, 0.0, 0.0], 100).unwrap();

    // Cannot return more points than exist in the collection.
    assert_eq!(
        results.len(),
        5,
        "should return all 5 points when k > collection size"
    );
    assert_eq!(results[0].point.id, 1, "exact match should remain top-1");
}

#[test]
fn test_search_results_ordered_by_similarity() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.search(&[1.0, 0.0, 0.0, 0.0], 5).unwrap();

    // Cosine similarity: higher score = more similar, sorted descending.
    for pair in results.windows(2) {
        assert!(
            pair[0].score >= pair[1].score,
            "Results should be sorted by descending similarity"
        );
    }
}

// ─── text_search() ──────────────────────────────────────────────────────────

#[test]
fn test_text_search_returns_matching_docs() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.text_search("hello", 10).unwrap();

    // Points 1, 3, and 5 contain "hello" in their text payload.
    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert!(ids.contains(&1), "id=1 should match 'hello'");
    assert!(ids.contains(&3), "id=3 should match 'hello'");
    assert!(ids.contains(&5), "id=5 should match 'hello'");
}

#[test]
fn test_text_search_no_match() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.text_search("nonexistent_term_xyz", 10).unwrap();

    assert!(results.is_empty());
}

// ─── search_with_ef() ───────────────────────────────────────────────────────

#[test]
fn test_search_with_ef_returns_results() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.search_with_ef(&[1.0, 0.0, 0.0, 0.0], 3, 200).unwrap();

    assert!(!results.is_empty());
    assert!(results.len() <= 3);
    // Exact match should still be top-1 with higher ef.
    assert_eq!(results[0].point.id, 1);
}

#[test]
fn test_search_with_ef_empty_collection() {
    let (coll, _dir) = create_test_vc();

    let results = coll.search_with_ef(&[0.5, 0.5, 0.0, 0.0], 5, 50).unwrap();

    assert!(results.is_empty());
}

// ─── search_with_filter() ───────────────────────────────────────────────────

#[test]
fn test_search_with_filter_equality() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let filter = Filter::new(Condition::eq("cat", "a"));
    let results = coll
        .search_with_filter(&[1.0, 0.0, 0.0, 0.0], 10, &filter)
        .unwrap();

    // Only points with cat="a" (ids 1, 3, 5) should be returned.
    for r in &results {
        let cat = r
            .point
            .payload
            .as_ref()
            .and_then(|p| p.get("cat"))
            .and_then(|v| v.as_str());
        assert_eq!(cat, Some("a"), "filter should only admit cat=a");
    }
}

#[test]
fn test_search_with_filter_no_match() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let filter = Filter::new(Condition::eq("cat", "nonexistent"));
    let results = coll
        .search_with_filter(&[1.0, 0.0, 0.0, 0.0], 10, &filter)
        .unwrap();

    assert!(results.is_empty());
}

// ─── search_ids() ───────────────────────────────────────────────────────────

#[test]
fn test_search_ids_returns_id_score_pairs() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll.search_ids(&[1.0, 0.0, 0.0, 0.0], 3).unwrap();

    assert_eq!(results.len(), 3);
    // Exact match (id=1) should be closest.
    assert_eq!(results[0].id, 1);
    // Cosine spans [-1, 1]; these fixture vectors all sit in the non-negative
    // orthant, so *their* cosines cannot be negative. The bound is a property
    // of this fixture, not of the metric — asserting it as a metric contract
    // is how the graph path's `[0, 1]` clamp went unnoticed.
    for r in &results {
        assert!(
            r.score >= 0.0,
            "non-negative fixture vectors cannot yield a negative cosine, got {}",
            r.score
        );
        assert!(r.score <= 1.0, "cosine cannot exceed 1, got {}", r.score);
    }
}

#[test]
fn test_search_ids_empty_collection() {
    let (coll, _dir) = create_test_vc();

    let results = coll.search_ids(&[1.0, 0.0, 0.0, 0.0], 5).unwrap();

    assert!(results.is_empty());
}

// ─── hybrid_search() ────────────────────────────────────────────────────────

#[test]
fn test_hybrid_search_combines_vector_and_text() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let results = coll
        .hybrid_search(&[1.0, 0.0, 0.0, 0.0], "hello", 5, None)
        .unwrap();

    // Point id=1 is both the vector nearest neighbor AND contains "hello",
    // so it should rank at or near the top.
    assert!(!results.is_empty());
    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert!(ids.contains(&1), "id=1 should appear in hybrid results");
}

#[test]
fn test_hybrid_search_with_alpha() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    // alpha=1.0 = pure vector: top result must be the vector NN (id=1).
    let vec_ids: Vec<u64> = coll
        .hybrid_search(&[1.0, 0.0, 0.0, 0.0], "hello", 3, Some(1.0))
        .unwrap()
        .iter()
        .map(|r| r.point.id)
        .collect();
    assert_eq!(
        vec_ids.first(),
        Some(&1),
        "alpha=1.0 top should be vector NN id=1"
    );

    // alpha=0.0 = pure text: id=3 ("hello foo", strong text match but
    // vector-orthogonal) surfaces into the top-3, whereas pure-vector ranking
    // drops it — proving alpha actually re-weights the fusion.
    let text_ids: Vec<u64> = coll
        .hybrid_search(&[1.0, 0.0, 0.0, 0.0], "hello", 3, Some(0.0))
        .unwrap()
        .iter()
        .map(|r| r.point.id)
        .collect();
    assert!(
        text_ids.contains(&3),
        "alpha=0.0 (text) should rank id=3 into top-3"
    );
    assert!(
        !vec_ids.contains(&3),
        "alpha=1.0 (vector) should NOT rank orthogonal id=3 into top-3"
    );
}

#[test]
fn test_hybrid_search_empty_collection() {
    let (coll, _dir) = create_test_vc();

    let results = coll
        .hybrid_search(&[1.0, 0.0, 0.0, 0.0], "hello", 5, None)
        .unwrap();

    assert!(results.is_empty());
}

// ─── execute_query() ────────────────────────────────────────────────────────

#[test]
fn test_execute_query_select_all_with_limit() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let query = crate::velesql::Parser::parse("SELECT * FROM coll LIMIT 3;").unwrap();
    let params = HashMap::new();
    let results = coll.execute_query(&query, &params).unwrap();

    assert_eq!(
        results.len(),
        3,
        "LIMIT 3 should return exactly 3 of the 5 seeded points"
    );
}

#[test]
fn test_execute_query_with_where_clause() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let query =
        crate::velesql::Parser::parse("SELECT * FROM coll WHERE cat = 'a' LIMIT 10;").unwrap();
    let params = HashMap::new();
    let results = coll.execute_query(&query, &params).unwrap();

    for r in &results {
        let cat = r
            .point
            .payload
            .as_ref()
            .and_then(|p| p.get("cat"))
            .and_then(|v| v.as_str());
        assert_eq!(cat, Some("a"));
    }
}

// ─── execute_query_str() ────────────────────────────────────────────────────

#[test]
fn test_execute_query_str_basic() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let params = HashMap::new();
    let results = coll
        .execute_query_str("SELECT * FROM coll LIMIT 5;", &params)
        .unwrap();

    assert_eq!(
        results.len(),
        5,
        "SELECT * over a 5-point collection with LIMIT 5 must return all 5 points"
    );
}

#[test]
fn test_execute_query_str_invalid_sql_returns_error() {
    let (coll, _dir) = create_test_vc();
    let params = HashMap::new();

    let result = coll.execute_query_str("THIS IS NOT SQL", &params);

    assert!(result.is_err(), "invalid SQL should produce an error");
}

#[test]
fn test_execute_query_str_with_filter() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let params = HashMap::new();
    let results = coll
        .execute_query_str("SELECT * FROM coll WHERE cat = 'b' LIMIT 10;", &params)
        .unwrap();

    for r in &results {
        let cat = r
            .point
            .payload
            .as_ref()
            .and_then(|p| p.get("cat"))
            .and_then(|v| v.as_str());
        assert_eq!(cat, Some("b"));
    }
}

#[test]
fn test_execute_query_str_returns_consistent_results() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);

    let params = HashMap::new();
    let sql = "SELECT * FROM coll LIMIT 3;";

    let r1 = coll.execute_query_str(sql, &params).unwrap();
    let r2 = coll.execute_query_str(sql, &params).unwrap();

    assert_eq!(r1.len(), 3, "LIMIT 3 should return exactly 3 results");
    let r1_ids: Vec<u64> = r1.iter().map(|r| r.point.id).collect();
    let r2_ids: Vec<u64> = r2.iter().map(|r| r.point.id).collect();
    assert_eq!(
        r1_ids, r2_ids,
        "repeated queries should return identical point IDs in the same order"
    );
}

// ─── enable_streaming() ────────────────────────────────────────────────────

/// A config the channel or the flush timer cannot run with is refused before
/// anything is spawned: tokio asserts on each of them, so they aborted the
/// process, and a refusal leaves no ingester behind.
#[tokio::test]
async fn test_enable_streaming_refuses_a_config_the_pipeline_cannot_run() {
    use crate::collection::streaming::StreamingConfig;
    let (coll, _dir) = create_test_vc();
    for (config, field) in [
        (StreamingConfig::new(0, 4, 50), "buffer_size"),
        (
            StreamingConfig::new(tokio::sync::Semaphore::MAX_PERMITS + 1, 4, 50),
            "buffer_size",
        ),
        (StreamingConfig::new(100, 4, 0), "flush_interval_ms"),
    ] {
        let err = coll
            .enable_streaming(config)
            .expect_err("test: an unusable config must be refused");
        assert!(matches!(err, crate::error::Error::Config(_)), "{err}");
        assert!(err.to_string().contains(field), "{err}");
    }
    assert!(
        coll.stream_insert(Point::new(1, vec![1.0, 0.0, 0.0, 0.0], None))
            .is_err(),
        "a refused config must not leave an ingester"
    );
}

/// A configured `batch_size` larger than memory streams like any other: the
/// drain task used to reserve the whole batch up front, which aborted the
/// process on `usize::MAX`.
#[tokio::test]
async fn test_enable_streaming_with_a_huge_batch_size_flushes_on_the_timer() {
    let (coll, _dir) = create_test_vc();
    coll.enable_streaming(crate::collection::streaming::StreamingConfig {
        buffer_size: 100,
        batch_size: usize::MAX,
        flush_interval_ms: 20,
    })
    .expect("test: valid streaming config");

    coll.stream_insert(Point::new(1, vec![1.0, 0.0, 0.0, 0.0], None))
        .expect("test: stream_insert ok");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while coll.get(&[1]).expect("test: read")[0].is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the timer flush never stored the point"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn test_enable_streaming_sends_and_searches() {
    let (coll, _dir) = create_test_vc();

    // Enable streaming ingestion via the VectorCollection public API.
    let config = crate::collection::streaming::StreamingConfig {
        buffer_size: 100,
        batch_size: 4,
        flush_interval_ms: 50,
    };
    coll.enable_streaming(config)
        .expect("test: valid streaming config");

    // Send points through the streaming channel.
    for i in 1..=4u64 {
        let mut vec = vec![0.0_f32; 4];
        // Reason: i is bounded 1..=4, always fits in usize
        #[allow(clippy::cast_possible_truncation)]
        let idx = (i as usize - 1) % 4;
        vec[idx] = 1.0;
        let p = Point::new(i, vec, None);
        coll.stream_insert(p).expect("test: stream_insert ok");
    }

    // Poll directly on search() until the streamed points are indexed and
    // the closest match (id=1) is returned first (max 5s).  Polling on
    // get() only confirms storage visibility but not HNSW index readiness;
    // using search() as the gate removes that race entirely.
    let query = [1.0_f32, 0.0, 0.0, 0.0];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut timed_out = false;
    let results = loop {
        let r = coll.search(&query, 4).expect("search should succeed");
        if r.first().is_some_and(|top| top.point.id == 1) {
            break r;
        }
        if tokio::time::Instant::now() >= deadline {
            timed_out = true;
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    assert!(
        !timed_out,
        "timed out waiting for streamed points to be searchable \
         (got {} results, top id = {:?})",
        results.len(),
        results.first().map(|h| h.point.id),
    );
    assert_eq!(results[0].point.id, 1, "closest match should be id=1");
}

#[test]
fn test_stream_insert_without_enable_returns_not_configured() {
    let (coll, _dir) = create_test_vc();

    let p = Point::new(1, vec![1.0, 0.0, 0.0, 0.0], None);
    let err = coll.stream_insert(p).unwrap_err();
    assert!(
        matches!(
            err,
            crate::collection::streaming::BackpressureError::NotConfigured
        ),
        "expected NotConfigured, got: {err}"
    );
}

// ─── hybrid_sparse_search_filtered() ─────────────────────────────────────────

/// Seeds points that carry BOTH a dense vector and a default-index sparse
/// vector, split across two `cat` values, so the filtered hybrid path has
/// something to exclude on each branch.
fn seed_sparse_points(coll: &VectorCollection) {
    use std::collections::BTreeMap;
    let mut points = Vec::new();
    for i in 0u64..8 {
        #[allow(clippy::cast_precision_loss)]
        let fi = i as f32;
        let mut sparse = BTreeMap::new();
        sparse.insert(
            String::new(), // default sparse index
            crate::index::sparse::SparseVector::new(vec![(10, 1.0 + fi), (20, 0.5)]),
        );
        points.push(Point {
            id: i,
            vector: vec![fi / 8.0, 0.5, 0.3, 0.1],
            payload: Some(json!({"cat": if i % 2 == 0 { "a" } else { "b" }})),
            sparse_vectors: Some(sparse),
        });
    }
    coll.upsert(points).unwrap();
}

/// The metadata filter must bound BOTH branches: no fused result may carry a
/// point the filter excludes. This pins the defect where the server's hybrid
/// dense+sparse path never read the request filter.
#[test]
fn hybrid_sparse_search_filtered_excludes_filtered_points() {
    let (coll, _dir) = create_test_vc();
    seed_sparse_points(&coll);

    let filter = Filter::new(Condition::eq("cat", "a"));
    let sparse_q = crate::index::sparse::SparseVector::new(vec![(10, 1.0)]);
    let strategy = crate::fusion::FusionStrategy::rrf_default();

    let filtered = coll
        .hybrid_sparse_search_filtered(
            &[0.5, 0.5, 0.3, 0.1],
            &sparse_q,
            8,
            "",
            &strategy,
            Some(&filter),
        )
        .unwrap();
    assert!(!filtered.is_empty(), "filtered hybrid search found nothing");
    for r in &filtered {
        assert_eq!(
            r.point.payload.as_ref().unwrap()["cat"],
            "a",
            "point {} leaked through the hybrid filter",
            r.point.id
        );
    }

    // Without a filter the excluded category is reachable — proving the
    // assertion above tested the filter, not the corpus.
    let unfiltered = coll
        .hybrid_sparse_search_filtered(&[0.5, 0.5, 0.3, 0.1], &sparse_q, 8, "", &strategy, None)
        .unwrap();
    assert!(
        unfiltered
            .iter()
            .any(|r| r.point.payload.as_ref().unwrap()["cat"] == "b"),
        "corpus setup broken: cat=b never surfaces even unfiltered"
    );
}

/// The unfiltered method must stay exactly the filtered method with `None` —
/// pins the delegation so the two paths cannot drift.
#[test]
fn hybrid_sparse_search_is_filtered_with_none() {
    let (coll, _dir) = create_test_vc();
    seed_sparse_points(&coll);

    let sparse_q = crate::index::sparse::SparseVector::new(vec![(10, 1.0)]);
    let strategy = crate::fusion::FusionStrategy::rrf_default();

    let plain = coll
        .hybrid_sparse_search(&[0.5, 0.5, 0.3, 0.1], &sparse_q, 5, "", &strategy)
        .unwrap();
    let none = coll
        .hybrid_sparse_search_filtered(&[0.5, 0.5, 0.3, 0.1], &sparse_q, 5, "", &strategy, None)
        .unwrap();
    let a: Vec<u64> = plain.iter().map(|r| r.point.id).collect();
    let b: Vec<u64> = none.iter().map(|r| r.point.id).collect();
    assert_eq!(a, b);
}

/// A dense query of the wrong dimension is the caller's error, not an empty
/// dense branch: the hybrid search used to swallow the dense failure and
/// answer with the sparse hits alone.
#[test]
fn hybrid_sparse_search_surfaces_a_dense_dimension_mismatch() {
    let (coll, _dir) = create_test_vc();
    seed_sparse_points(&coll);
    let sparse_q = crate::index::sparse::SparseVector::new(vec![(10, 1.0)]);
    let strategy = crate::fusion::FusionStrategy::rrf_default();

    let err = coll
        .hybrid_sparse_search(&[0.5, 0.5], &sparse_q, 5, "", &strategy)
        .expect_err("a 2-dim dense query on a 4-dim collection must fail");

    assert!(
        matches!(
            err,
            crate::error::Error::DimensionMismatch {
                expected: 4,
                actual: 2
            }
        ),
        "got {err:?}"
    );
}

/// An unknown sparse index is an error, as it is for the sparse-only search
/// (`VectorCollection::sparse_search`) — not an empty sparse branch the fusion skips.
#[test]
fn hybrid_sparse_search_on_an_unknown_sparse_index_is_an_error() {
    let (coll, _dir) = create_test_vc();
    seed_sparse_points(&coll);
    let sparse_q = crate::index::sparse::SparseVector::new(vec![(10, 1.0)]);
    let strategy = crate::fusion::FusionStrategy::rrf_default();

    let err = coll
        .hybrid_sparse_search(&[0.5, 0.5, 0.3, 0.1], &sparse_q, 5, "missing", &strategy)
        .expect_err("an unknown sparse index must fail");

    assert_eq!(
        err.to_string(),
        "[VELES-009] Configuration error: Sparse index 'missing' not found"
    );
}

/// The public hybrid search fuses through the collection's own
/// `fuse_dense_sparse`, which aligns a distance metric's polarity (#2102). On
/// a Euclidean collection a score-level strategy (RSF) must therefore rank
/// the dense-nearest point first.
#[test]
fn hybrid_sparse_search_aligns_distance_polarity() {
    let dir = TempDir::new().unwrap();
    let coll = VectorCollection::create(
        dir.path().join("euclid"),
        "euclid",
        4,
        DistanceMetric::Euclidean,
        StorageMode::Full,
    )
    .unwrap();
    seed_sparse_points(&coll);
    // Same weight on every point: the sparse branch ties, the dense one decides.
    let sparse_q = crate::index::sparse::SparseVector::new(vec![(20, 1.0)]);
    let rsf = crate::fusion::FusionStrategy::relative_score(0.5, 0.5).unwrap();
    let dense_q = [0.0, 0.5, 0.3, 0.1]; // point 0's vector

    let public: Vec<u64> = coll
        .hybrid_sparse_search(&dense_q, &sparse_q, 3, "", &rsf)
        .unwrap()
        .iter()
        .map(|r| r.point.id)
        .collect();
    assert_eq!(
        public.first(),
        Some(&0),
        "dense-nearest first, got {public:?}"
    );
}

/// A sparse term no point carries leaves the sparse branch empty. The result
/// is still fused, so its scores have the direction the strategy states
/// (`fused_direction` of a distance branch and a relevance branch: higher is
/// better) instead of the dense branch's raw distances, which a caller
/// reading them as fused would rank backwards.
#[test]
fn hybrid_sparse_search_with_an_empty_sparse_branch_still_returns_fused_scores() {
    let dir = TempDir::new().unwrap();
    let coll = VectorCollection::create(
        dir.path().join("euclid_empty_sparse"),
        "euclid_empty_sparse",
        4,
        DistanceMetric::Euclidean,
        StorageMode::Full,
    )
    .unwrap();
    seed_sparse_points(&coll);
    let absent_term = crate::index::sparse::SparseVector::new(vec![(99_999, 1.0)]);
    let dense_q = [0.0, 0.5, 0.3, 0.1]; // point 0's vector, distance 0

    for strategy in [
        crate::fusion::FusionStrategy::rrf_default(),
        crate::fusion::FusionStrategy::relative_score(0.5, 0.5).unwrap(),
        crate::fusion::FusionStrategy::Average,
    ] {
        let results = coll
            .hybrid_sparse_search(&dense_q, &absent_term, 3, "", &strategy)
            .unwrap();

        assert_eq!(results.first().map(|r| r.point.id), Some(0), "{strategy:?}");
        assert!(
            results.windows(2).all(|w| w[0].score >= w[1].score),
            "{strategy:?}: fused scores are higher-is-better, best first: {:?}",
            results.iter().map(|r| r.score).collect::<Vec<_>>()
        );
    }
}

/// `search_dense` honours every knob it is given together: a filter with a
/// quality profile or an `ef` still filters, and answers what the dedicated
/// leaf answers — a caller holding both no longer has to drop one.
#[test]
fn test_search_dense_runs_the_leaf_for_its_knobs() {
    let (coll, _dir) = create_test_vc();
    seed_points(&coll);
    let query = [1.0, 0.1, 0.0, 0.0];
    let cat_a = Filter::new(Condition::eq("cat", "a"));
    let ids = |r: Vec<crate::SearchResult>| r.iter().map(|h| h.point.id).collect::<Vec<_>>();

    let perfect = crate::SearchQuality::Perfect;
    let filtered = coll
        .search_dense(&query, 5, None, Some(perfect), Some(&cat_a))
        .unwrap();
    assert!(filtered
        .iter()
        .all(|h| h.point.payload.as_ref().unwrap()["cat"] == "a"));
    assert_eq!(
        ids(filtered),
        ids(coll
            .search_with_quality_and_filter(&query, 5, perfect, &cat_a)
            .unwrap())
    );

    let ef_filtered = coll
        .search_dense(&query, 5, Some(64), None, Some(&cat_a))
        .unwrap();
    assert!(ef_filtered
        .iter()
        .all(|h| h.point.payload.as_ref().unwrap()["cat"] == "a"));

    assert_eq!(
        ids(coll.search_dense(&query, 3, None, None, None).unwrap()),
        ids(coll.search(&query, 3).unwrap())
    );
}
