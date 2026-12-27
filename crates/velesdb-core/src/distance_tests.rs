//! Tests for `distance` module

use super::distance::*;

#[test]
fn test_cosine_similarity() {
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![1.0, 0.0, 0.0];
    let similarity = DistanceMetric::Cosine.calculate(&a, &b);
    assert!((similarity - 1.0).abs() < 1e-6);

    let c = vec![0.0, 1.0, 0.0];
    let similarity = DistanceMetric::Cosine.calculate(&a, &c);
    assert!(similarity.abs() < 1e-6);
}

#[test]
fn test_euclidean_distance() {
    let a = vec![0.0, 0.0, 0.0];
    let b = vec![3.0, 4.0, 0.0];
    let distance = DistanceMetric::Euclidean.calculate(&a, &b);
    assert!((distance - 5.0).abs() < 1e-6);
}

#[test]
fn test_dot_product() {
    let a = vec![1.0, 2.0, 3.0];
    let b = vec![4.0, 5.0, 6.0];
    let product = DistanceMetric::DotProduct.calculate(&a, &b);
    assert!((product - 32.0).abs() < 1e-6);
}

#[test]
fn test_higher_is_better() {
    // Cosine: higher similarity = more similar
    assert!(DistanceMetric::Cosine.higher_is_better());

    // DotProduct: higher product = more similar
    assert!(DistanceMetric::DotProduct.higher_is_better());

    // Euclidean: lower distance = more similar
    assert!(!DistanceMetric::Euclidean.higher_is_better());
}

#[test]
fn test_metric_serialization() {
    // Test that metrics can be serialized/deserialized
    let metric = DistanceMetric::Cosine;
    let json = serde_json::to_string(&metric).unwrap();
    let deserialized: DistanceMetric = serde_json::from_str(&json).unwrap();
    assert_eq!(metric, deserialized);

    let metric = DistanceMetric::Euclidean;
    let json = serde_json::to_string(&metric).unwrap();
    let deserialized: DistanceMetric = serde_json::from_str(&json).unwrap();
    assert_eq!(metric, deserialized);

    let metric = DistanceMetric::DotProduct;
    let json = serde_json::to_string(&metric).unwrap();
    let deserialized: DistanceMetric = serde_json::from_str(&json).unwrap();
    assert_eq!(metric, deserialized);

    let metric = DistanceMetric::Hamming;
    let json = serde_json::to_string(&metric).unwrap();
    let deserialized: DistanceMetric = serde_json::from_str(&json).unwrap();
    assert_eq!(metric, deserialized);

    let metric = DistanceMetric::Jaccard;
    let json = serde_json::to_string(&metric).unwrap();
    let deserialized: DistanceMetric = serde_json::from_str(&json).unwrap();
    assert_eq!(metric, deserialized);
}

// =========================================================================
// TDD Tests for Hamming Distance
// =========================================================================

#[test]
fn test_hamming_distance_identical() {
    // Identical binary vectors should have distance 0
    let a = vec![1.0, 0.0, 1.0, 0.0];
    let b = vec![1.0, 0.0, 1.0, 0.0];
    let distance = DistanceMetric::Hamming.calculate(&a, &b);
    assert!(
        (distance - 0.0).abs() < 1e-6,
        "Identical vectors: distance = 0"
    );
}

#[test]
fn test_hamming_distance_completely_different() {
    // Completely different binary vectors
    let a = vec![1.0, 1.0, 1.0, 1.0];
    let b = vec![0.0, 0.0, 0.0, 0.0];
    let distance = DistanceMetric::Hamming.calculate(&a, &b);
    assert!(
        (distance - 4.0).abs() < 1e-6,
        "All bits differ: distance = 4"
    );
}

#[test]
fn test_hamming_distance_partial() {
    // Some bits differ
    let a = vec![1.0, 0.0, 1.0, 0.0];
    let b = vec![1.0, 1.0, 0.0, 0.0];
    let distance = DistanceMetric::Hamming.calculate(&a, &b);
    assert!((distance - 2.0).abs() < 1e-6, "2 bits differ: distance = 2");
}

#[test]
fn test_hamming_higher_is_better() {
    // Hamming: lower distance = more similar
    assert!(!DistanceMetric::Hamming.higher_is_better());
}

// =========================================================================
// TDD Tests for Jaccard Similarity
// =========================================================================

#[test]
fn test_jaccard_similarity_identical() {
    // Identical sets should have similarity 1.0
    let a = vec![1.0, 0.0, 1.0, 1.0];
    let b = vec![1.0, 0.0, 1.0, 1.0];
    let similarity = DistanceMetric::Jaccard.calculate(&a, &b);
    assert!(
        (similarity - 1.0).abs() < 1e-6,
        "Identical sets: similarity = 1.0"
    );
}

#[test]
fn test_jaccard_similarity_disjoint() {
    // Disjoint sets should have similarity 0.0
    let a = vec![1.0, 1.0, 0.0, 0.0];
    let b = vec![0.0, 0.0, 1.0, 1.0];
    let similarity = DistanceMetric::Jaccard.calculate(&a, &b);
    assert!(
        (similarity - 0.0).abs() < 1e-6,
        "Disjoint sets: similarity = 0.0"
    );
}

#[test]
fn test_jaccard_similarity_partial_overlap() {
    // Partial overlap: intersection=2, union=4, similarity=0.5
    let a = vec![1.0, 1.0, 1.0, 0.0];
    let b = vec![1.0, 1.0, 0.0, 1.0];
    let similarity = DistanceMetric::Jaccard.calculate(&a, &b);
    assert!(
        (similarity - 0.5).abs() < 1e-6,
        "Partial overlap: similarity = 0.5"
    );
}

#[test]
fn test_jaccard_similarity_empty_sets() {
    // Both empty sets - defined as 1.0 (identical)
    let a = vec![0.0, 0.0, 0.0, 0.0];
    let b = vec![0.0, 0.0, 0.0, 0.0];
    let similarity = DistanceMetric::Jaccard.calculate(&a, &b);
    assert!(
        (similarity - 1.0).abs() < 1e-6,
        "Empty sets: similarity = 1.0"
    );
}

#[test]
fn test_jaccard_higher_is_better() {
    // Jaccard: higher similarity = more similar
    assert!(DistanceMetric::Jaccard.higher_is_better());
}

// =========================================================================
// TDD Tests for sort_results (QW-1 Refactoring)
// =========================================================================

#[test]
fn test_sort_results_cosine_descending() {
    let mut results = vec![(1, 0.7), (2, 0.9), (3, 0.8)];
    DistanceMetric::Cosine.sort_results(&mut results);
    assert_eq!(results[0].0, 2); // Highest first
    assert_eq!(results[1].0, 3);
    assert_eq!(results[2].0, 1);
}

#[test]
fn test_sort_results_euclidean_ascending() {
    let mut results = vec![(1, 5.0), (2, 2.0), (3, 3.0)];
    DistanceMetric::Euclidean.sort_results(&mut results);
    assert_eq!(results[0].0, 2); // Lowest first
    assert_eq!(results[1].0, 3);
    assert_eq!(results[2].0, 1);
}

#[test]
fn test_sort_results_dot_product_descending() {
    let mut results = vec![(1, 10.0), (2, 30.0), (3, 20.0)];
    DistanceMetric::DotProduct.sort_results(&mut results);
    assert_eq!(results[0].0, 2); // Highest first
}

#[test]
fn test_sort_results_hamming_ascending() {
    let mut results = vec![(1, 4.0), (2, 1.0), (3, 2.0)];
    DistanceMetric::Hamming.sort_results(&mut results);
    assert_eq!(results[0].0, 2); // Lowest first
}

/// A score tie ranks by ascending id, whichever way the metric sorts.
#[test]
fn sort_scored_results_breaks_a_tie_by_ascending_id() {
    use crate::scored_result::ScoredResult;

    for (metric, order) in [
        (DistanceMetric::Cosine, [2, 1, 3, 5]),
        (DistanceMetric::Euclidean, [1, 3, 5, 2]),
    ] {
        let mut rows = [(5, 0.5), (3, 0.5), (2, 0.9), (1, 0.5)]
            .map(|(id, score)| ScoredResult::new(id, score));
        metric.sort_scored_results(&mut rows);
        assert_eq!(rows.map(|row| row.id), order, "{metric:?}");
    }
}

#[test]
fn test_sort_results_jaccard_descending() {
    let mut results = vec![(1, 0.3), (2, 0.9), (3, 0.5)];
    DistanceMetric::Jaccard.sort_results(&mut results);
    assert_eq!(results[0].0, 2); // Highest first
}

#[test]
fn test_sort_results_handles_nan() {
    let mut results = vec![(1, f32::NAN), (2, 0.5), (3, 0.8)];
    // Should not panic with NaN values
    DistanceMetric::Cosine.sort_results(&mut results);
    let order: Vec<u64> = results.iter().map(|r| r.0).collect();
    assert_eq!(order, [3, 2, 1], "NaN ranks last, after 0.8 and 0.5");
}

/// A NaN score ranks last whatever its sign bit, in both metric directions.
///
/// Bare `total_cmp` put a positive NaN first in a descending sort and a
/// negative NaN first in an ascending one, and the sign a runtime NaN gets is
/// architecture-defined (negative on `x86_64`, positive on `aarch64`).
#[test]
fn test_sort_results_ranks_nan_last_whatever_its_sign() {
    let negative_nan = -f32::NAN;
    assert!(f32::NAN.is_sign_positive() && negative_nan.is_sign_negative());
    for metric in [DistanceMetric::Cosine, DistanceMetric::Euclidean] {
        for nan in [f32::NAN, negative_nan] {
            let mut results = vec![
                (1_u64, nan),
                (2, 0.5),
                (3, f32::INFINITY),
                (4, f32::NEG_INFINITY),
            ];
            metric.sort_results(&mut results);
            let order: Vec<u64> = results.iter().map(|r| r.0).collect();
            let expected = if metric.higher_is_better() {
                [3, 2, 4, 1]
            } else {
                [4, 2, 3, 1]
            };
            assert_eq!(
                order,
                expected,
                "{metric:?}, NaN sign negative: {}",
                nan.is_sign_negative()
            );
        }
    }
}

#[test]
fn test_rank_scores_is_total_on_nan_pairs() {
    use crate::distance::rank_scores;
    use std::cmp::Ordering;
    for higher_is_better in [true, false] {
        assert_eq!(
            rank_scores(f32::NAN, -f32::NAN, higher_is_better),
            Ordering::Equal
        );
        assert_eq!(
            rank_scores(f32::NAN, 1.0, higher_is_better),
            Ordering::Greater
        );
        assert_eq!(
            rank_scores(1.0, -f32::NAN, higher_is_better),
            Ordering::Less
        );
    }
}

/// `-0.0` and `0.0` are one score: they tie in both directions, as they did
/// under the `partial_cmp` comparators this one replaced.
#[test]
fn test_rank_scores_ties_signed_zeros() {
    use crate::distance::rank_scores;
    use std::cmp::Ordering;
    for higher_is_better in [true, false] {
        assert_eq!(rank_scores(-0.0, 0.0, higher_is_better), Ordering::Equal);
        assert_eq!(rank_scores(0.0, -0.0, higher_is_better), Ordering::Equal);
    }
}

#[test]
fn test_sort_results_empty_input_does_not_panic() {
    let mut results: Vec<(u64, f32)> = vec![];
    // Empty input is the trivial boundary case: sort_results must not panic
    // (e.g. must not assume a non-empty slice / index results[0]).
    DistanceMetric::Cosine.sort_results(&mut results);
}

#[test]
fn test_parse_aliases() {
    assert_eq!(
        DistanceMetric::parse_alias("cosine"),
        Some(DistanceMetric::Cosine)
    );
    assert_eq!(
        DistanceMetric::parse_alias("L2"),
        Some(DistanceMetric::Euclidean)
    );
    assert_eq!(
        DistanceMetric::parse_alias("inner"),
        Some(DistanceMetric::DotProduct)
    );
    assert_eq!(
        DistanceMetric::parse_alias("hamming"),
        Some(DistanceMetric::Hamming)
    );
    assert_eq!(
        DistanceMetric::parse_alias("jaccard"),
        Some(DistanceMetric::Jaccard)
    );
    assert_eq!(DistanceMetric::parse_alias("unknown"), None);
}

#[test]
fn test_canonical_names_and_from_str() {
    use std::str::FromStr;

    assert_eq!(DistanceMetric::Cosine.canonical_name(), "cosine");
    assert_eq!(DistanceMetric::Euclidean.canonical_name(), "euclidean");
    assert_eq!(DistanceMetric::DotProduct.canonical_name(), "dot");
    assert_eq!(DistanceMetric::Hamming.canonical_name(), "hamming");
    assert_eq!(DistanceMetric::Jaccard.canonical_name(), "jaccard");

    assert_eq!(
        DistanceMetric::from_str("dotproduct").unwrap(),
        DistanceMetric::DotProduct
    );
    assert!(DistanceMetric::from_str("invalid").is_err());
}

#[test]
fn test_parse_ip_alias() {
    use std::str::FromStr;

    // "ip" (inner product) is a common alias for DotProduct in ML ecosystems
    assert_eq!(
        DistanceMetric::from_str("ip").unwrap(),
        DistanceMetric::DotProduct
    );
    assert_eq!(
        DistanceMetric::from_str("IP").unwrap(),
        DistanceMetric::DotProduct
    );
    assert_eq!(
        DistanceMetric::parse_alias("ip"),
        Some(DistanceMetric::DotProduct)
    );
    assert_eq!(
        DistanceMetric::parse_alias("  IP  "),
        Some(DistanceMetric::DotProduct)
    );
}

// ---------------------------------------------------------------------------
// Score contract (`score_range` / `clamp_score`)
// ---------------------------------------------------------------------------

/// The declared range must match what `calculate` can actually produce.
///
/// These two travelled separately once: `transform_score` on the HNSW path
/// floored cosine at 0.0 while `calculate` returned the real cosine, so the
/// same document scored differently depending on which path ranked it.
#[test]
fn score_range_matches_what_calculate_produces() {
    let aligned = vec![1.0_f32, 0.0, 0.0];
    let opposed = vec![-1.0_f32, 0.0, 0.0];

    let cosine = DistanceMetric::Cosine.calculate(&aligned, &opposed);
    let (low, high) = DistanceMetric::Cosine
        .score_range()
        .expect("cosine is a bounded metric");
    assert!(
        (cosine - low).abs() < 1e-6,
        "opposed vectors must reach the declared floor {low}, got {cosine}"
    );
    assert!((high - 1.0).abs() < f32::EPSILON);

    // Jaccard over non-negative weights cannot go below zero.
    let disjoint_a = vec![1.0_f32, 0.0];
    let disjoint_b = vec![0.0_f32, 1.0];
    let jaccard = DistanceMetric::Jaccard.calculate(&disjoint_a, &disjoint_b);
    let (j_low, j_high) = DistanceMetric::Jaccard
        .score_range()
        .expect("jaccard is a bounded metric");
    assert!((j_low - 0.0).abs() < f32::EPSILON);
    assert!((j_high - 1.0).abs() < f32::EPSILON);
    assert!(jaccard >= j_low && jaccard <= j_high);
}

/// Cosine keeps its sign; Jaccard keeps its floor.
#[test]
fn clamp_score_respects_each_metrics_own_floor() {
    assert!((DistanceMetric::Cosine.clamp_score(-0.5) + 0.5).abs() < f32::EPSILON);
    assert!(DistanceMetric::Jaccard.clamp_score(-0.5).abs() < f32::EPSILON);
}

/// Drift past a boundary is absorbed; a value inside the range is untouched.
#[test]
fn clamp_score_absorbs_boundary_drift_without_moving_interior_values() {
    assert!((DistanceMetric::Cosine.clamp_score(1.000_001) - 1.0).abs() < f32::EPSILON);
    assert!((DistanceMetric::Cosine.clamp_score(-1.000_001) + 1.0).abs() < f32::EPSILON);
    assert!((DistanceMetric::Cosine.clamp_score(0.25) - 0.25).abs() < f32::EPSILON);
}

/// An unbounded metric is passed through, not squeezed into someone's range.
#[test]
fn clamp_score_leaves_unbounded_metrics_alone() {
    for metric in [
        DistanceMetric::Euclidean,
        DistanceMetric::Hamming,
        DistanceMetric::DotProduct,
    ] {
        assert!(
            metric.score_range().is_none(),
            "{metric:?} is unbounded and must declare no range"
        );
        for value in [-42.0_f32, 0.0, 1.5, 9_000.0] {
            assert!(
                (metric.clamp_score(value) - value).abs() < f32::EPSILON,
                "{metric:?} must pass {value} through unchanged"
            );
        }
    }
}

/// On in-contract input, a bounded metric's `calculate` already lands inside
/// its declared range, so the clamp is the identity.
///
/// "In contract" differs per metric and that is the point: cosine is defined
/// for any real vector, so an anti-correlated pair belongs in its set;
/// Jaccard is defined over set-like (non-negative) weights, so it gets
/// non-negative pairs. See
/// [`jaccard_calculate_escapes_its_declared_range_on_negative_weights`] for
/// what happens outside that contract.
#[test]
fn clamp_score_is_the_identity_on_real_calculate_output() {
    let cosine_pairs: [(&[f32], &[f32]); 4] = [
        (&[1.0, 0.0, 0.0], &[1.0, 0.0, 0.0]),
        (&[1.0, 0.0, 0.0], &[-1.0, 0.0, 0.0]),
        (&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]),
        (&[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0]),
    ];
    let jaccard_pairs: [(&[f32], &[f32]); 4] = [
        (&[1.0, 0.0, 0.0], &[1.0, 0.0, 0.0]),
        (&[1.0, 0.0, 0.0], &[0.0, 1.0, 0.0]),
        (&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]),
        (&[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0]),
    ];

    for (metric, pairs) in [
        (DistanceMetric::Cosine, cosine_pairs),
        (DistanceMetric::Jaccard, jaccard_pairs),
    ] {
        for (a, b) in pairs {
            let raw = metric.calculate(a, b);
            let clamped = metric.clamp_score(raw);
            assert!(
                (raw - clamped).abs() < f32::EPSILON,
                "{metric:?} produced {raw} on {a:?} vs {b:?}, outside its declared range"
            );
        }
    }
}

/// Jaccard's dispatch seam enforces the declared range on out-of-contract
/// input.
///
/// `jaccard_scalar` is `intersection / union` with no clamp, where
/// `cosine_scalar` ends in `.clamp(-1.0, 1.0)`. Feed a negative weight
/// (meaningless for a set-like metric, but nothing rejects it at insert) and
/// the kernels produce -1.0 — while `score_range` declares `[0, 1]`. Before
/// the fix, `calculate` returned the raw kernel output and only the paths
/// routing through `clamp_score` saw the floor, a path disagreement of the
/// shape this module's score contract exists to prevent (#2095).
///
/// The clamp sits in `jaccard_similarity_native`, the single dispatch seam
/// every ISA kernel (scalar, AVX2/AVX-512, NEON) is reached through, so this
/// test passes on every architecture.
#[test]
fn jaccard_calculate_stays_in_its_declared_range_on_negative_weights() {
    let positive = vec![1.0_f32, 0.0, 0.0];
    let negative = vec![-1.0_f32, 0.0, 0.0];

    let raw = DistanceMetric::Jaccard.calculate(&positive, &negative);
    let (low, high) = DistanceMetric::Jaccard
        .score_range()
        .expect("jaccard is bounded");

    assert!(
        (low..=high).contains(&raw),
        "expected the dispatch seam to clamp the kernel output into [{low}, {high}], got {raw}"
    );
    // On out-of-contract input the clamp is the floor: every kernel produces
    // a non-positive ratio on a positive-vs-negative pair.
    assert!((raw - low).abs() < f32::EPSILON);
}

#[test]
fn checked_calculate_refuses_vectors_it_cannot_compare() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
        DistanceMetric::Jaccard,
    ] {
        assert_eq!(
            metric.checked_calculate(&[], &[1.0, 0.0]),
            None,
            "{metric:?}"
        );
        assert_eq!(
            metric.checked_calculate(&[1.0], &[1.0, 0.0]),
            None,
            "{metric:?}"
        );
        assert_eq!(metric.checked_calculate(&[], &[]), None, "{metric:?}");
        let (a, b) = ([1.0, 0.0], [0.0, 1.0]);
        assert_eq!(
            metric.checked_calculate(&a, &b),
            Some(metric.calculate(&a, &b)),
            "{metric:?}"
        );
    }
}
