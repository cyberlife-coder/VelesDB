//! Tests for `RaBitQPrecisionHnsw`.
//!
//! The state-machine contracts shared with every quantized-precision codec
//! (lazy training, install alignment, rerank semantics, fallback guards,
//! recall) are pinned through the generic suites in
//! [`precision_contract_tests`](super::precision_contract_tests); this module
//! instantiates them for the `RaBitQ` codec and adds the `RaBitQ`-specific
//! pins (binary-path config contract, metric-ordered rerank on unit
//! vectors).

use super::precision_contract_tests as suite;
use super::rabitq_precision::{RaBitQCodec, RaBitQPrecisionConfig};
use crate::distance::DistanceMetric;

/// Config that forces the binary path on small test indexes (the default
/// `min_index_size` of 5000 would route them to the exact-f32 fallback).
fn binary_path_config() -> RaBitQPrecisionConfig {
    RaBitQPrecisionConfig {
        min_index_size: 0,
        ..RaBitQPrecisionConfig::default()
    }
}

// =========================================================================
// Shared state-machine contracts, instantiated for the RaBitQ codec
// =========================================================================

#[test]
fn test_rabitq_precision_empty_index() {
    suite::check_empty_index::<RaBitQCodec>(64);
}

#[test]
fn test_rabitq_precision_fallback_when_untrained() {
    suite::check_untrained_fallback::<RaBitQCodec>(32);
}

#[test]
fn test_rabitq_precision_insert_trains_lazily() {
    suite::check_lazy_train_at_threshold::<RaBitQCodec>(64);
}

#[test]
fn test_rabitq_precision_force_train() {
    suite::check_force_train::<RaBitQCodec>(64);
}

#[test]
fn test_rabitq_precision_search_after_training() {
    suite::check_post_training_search_sorted::<RaBitQCodec>(64);
}

#[test]
fn test_rabitq_precision_insert_after_training() {
    suite::check_insert_after_training_alignment::<RaBitQCodec>(32);
}

#[test]
fn test_rabitq_euclidean_returns_sqrt_not_squared() {
    suite::check_euclidean_rerank_is_sqrt::<RaBitQCodec>(32);
}

/// Below `min_index_size`, a TRAINED index must skip the binary path and
/// return exactly the pre-training f32 results.
#[test]
fn test_rabitq_below_min_index_size_falls_back_to_f32() {
    suite::check_below_min_index_fallback::<RaBitQCodec>(32);
}

/// Verifies recall@10 >= 0.95 on 10K vectors with `RaBitQ` traversal
/// through the default configuration (EPIC-055).
#[test]
fn test_rabitq_precision_recall_above_threshold() {
    suite::check_recall_10k::<RaBitQCodec>();
}

// =========================================================================
// install_trained_rabitq (quantization wiring across restarts)
// =========================================================================

/// Trains a `RaBitQ` quantizer from samples (generic-suite adapter).
#[cfg(feature = "persistence")]
fn train_rabitq(samples: &[Vec<f32>]) -> std::sync::Arc<crate::quantization::RaBitQIndex> {
    std::sync::Arc::new(crate::quantization::RaBitQIndex::train(samples, 42).expect("train"))
}

/// Installing a pre-trained quantizer must encode every existing vector and
/// activate `RaBitQ` search with recall parity against the f32 baseline
/// (>= 0.7 — binary codes are coarser than SQ8's).
#[cfg(feature = "persistence")]
#[test]
fn test_install_trained_rabitq_encodes_existing_vectors() {
    suite::check_install_encodes_existing::<RaBitQCodec>(64, train_rabitq, 0.7);
}

/// Inserts after install must stay aligned with NodeId order.
#[cfg(feature = "persistence")]
#[test]
fn test_install_trained_rabitq_then_insert_keeps_alignment() {
    suite::check_install_then_insert_alignment::<RaBitQCodec>(64, train_rabitq);
}

// =========================================================================
// RaBitQ-specific pins
// =========================================================================

/// Default `min_index_size` must match the documented threshold (5000).
#[test]
fn test_rabitq_precision_config_default_min_index_size() {
    assert_eq!(RaBitQPrecisionConfig::default().min_index_size, 5000);
}

// =========================================================================
// Regression: rerank must sort by METRIC semantics, not ascending raw value.
// After transform_score, Cosine/DotProduct are similarities (higher =
// better); an ascending sort + truncate(k) keeps the k WORST candidates.
// =========================================================================

/// Builds a trained `RaBitQ` index over `n` unit vectors and searches with
/// the self-query, asserting top-1 identity and recall@k >= 0.95.
///
/// Uses 64 dims (vs 32 for SQ8 tests): `RaBitQ` allocates 1 bit per dim,
/// and 32-bit codes are too coarse to rank near-orthogonal random vectors.
fn run_rabitq_self_query(metric: DistanceMetric) {
    let (dim, k) = (64, 10);
    let (hnsw, vectors) = suite::trained_planted_backend::<RaBitQCodec>(metric, dim);
    let query = &vectors[suite::PLANTED_QUERY_ID];

    let results = hnsw.search_with_config(query, k, 100, &binary_path_config());

    suite::assert_top1_and_recall(&results, &vectors, suite::PLANTED_QUERY_ID, metric, k);
}

#[test]
fn test_rabitq_cosine_rerank_keeps_best_candidates() {
    run_rabitq_self_query(DistanceMetric::Cosine);
}

#[test]
fn test_rabitq_dot_product_rerank_keeps_best_candidates() {
    run_rabitq_self_query(DistanceMetric::DotProduct);
}

/// Cosine binary traversal must survive an unnormalized query — codes and
/// prepared query live in the same (stored, unit-norm) space. Before the
/// codec unification, live inserts encoded the RAW vector while the
/// restore path re-encoded the normalized stored form; the centroid
/// subtraction in the encoding is not scale-invariant, so the two
/// diverged on cosine collections. This pins the aligned behavior.
#[test]
fn test_rabitq_cosine_unnormalized_query_matches_normalized() {
    suite::check_cosine_scale_invariance::<RaBitQCodec>(64);
}

/// A locality reorder must not desynchronize the RaBitQ store from the graph.
#[test]
fn test_rabitq_recall_survives_locality_reorder() {
    suite::check_recall_survives_reorder::<RaBitQCodec>();
}

/// An engaged `RaBitQ` walk returns the scores of the f32 vectors.
#[test]
fn test_rabitq_engaged_walk_scores_as_the_f32_walk() {
    suite::check_engaged_walk_scores_as_the_f32_walk::<RaBitQCodec>(64);
}

/// Rows of positive coordinates lie on one side of the origin, where the
/// nearest to a query is seldom the one of the largest inner product.
#[test]
fn test_rabitq_ranks_positive_rows_by_inner_product() {
    use rand::{RngExt, SeedableRng};
    const DIM: usize = 64;
    let mut rng = rand::rngs::StdRng::seed_from_u64(11);
    let mut row = || -> Vec<f32> { (0..DIM).map(|_| rng.random::<f32>()).collect() };
    let rows: Vec<Vec<f32>> = (0..3_000).map(|_| row()).collect();
    let hnsw = suite::trained_backend::<RaBitQCodec>(DistanceMetric::DotProduct, &rows);

    let (mut found, k) = (0, 10);
    for query in (0..20).map(|_| row()) {
        let best = suite::brute_force_top_ids(&rows, &query, DistanceMetric::DotProduct, k);
        let results = hnsw.search_with_config(&query, k, 128, &binary_path_config());
        found += results.iter().filter(|(id, _)| best.contains(id)).count();
    }
    assert!(found >= 180, "{found} of the 200 best rows");
}
