//! Tests for `FusionStrategy` implementations.

use super::strategy::{
    min_max_normalize, sort_fused_results, FusionError, FusionStrategy, ScoreDirection,
    DEFAULT_WEIGHTED_AVG_WEIGHT, DEFAULT_WEIGHTED_HIT_WEIGHT, DEFAULT_WEIGHTED_MAX_WEIGHT,
};

// =============================================================================
// Regression (#2102): score-level strategies must honor branch polarity.
// Pre-fix every strategy assumed higher-is-better, so Euclidean/Hamming
// distance branches were fused and sorted inverted (farthest first).
// =============================================================================

/// Two Euclidean-distance branches (best-first ascending). doc1 is the near
/// document in both; doc2 is far in both.
fn distance_branches() -> Vec<Vec<(u64, f32)>> {
    vec![vec![(1, 0.1), (2, 3.0)], vec![(1, 0.2), (2, 2.9)]]
}

fn all_lower(n: usize) -> Vec<ScoreDirection> {
    vec![ScoreDirection::LowerIsBetter; n]
}

#[test]
fn test_directed_maximum_lower_is_better_keeps_nearest_first() {
    let fused = FusionStrategy::Maximum
        .fuse_with_directions(distance_branches(), &all_lower(2))
        .expect("fuse");

    // "Maximum" = best score per doc = the SMALLEST distance; nearest first.
    assert_eq!(fused[0].0, 1, "nearest doc must rank first, got {fused:?}");
    assert!(
        (fused[0].1 - 0.1).abs() < 1e-6,
        "doc1 keeps its best (smallest) distance, got {}",
        fused[0].1
    );
    assert!(
        (fused[1].1 - 2.9).abs() < 1e-6,
        "doc2 keeps its best (smallest) distance, got {}",
        fused[1].1
    );
}

#[test]
fn test_directed_average_lower_is_better_ascending_metric_units() {
    let fused = FusionStrategy::Average
        .fuse_with_directions(distance_branches(), &all_lower(2))
        .expect("fuse");

    assert_eq!(fused[0].0, 1, "smallest average distance first");
    assert!(
        (fused[0].1 - 0.15).abs() < 1e-6,
        "average stays in metric units (0.15), got {}",
        fused[0].1
    );
    assert!((fused[1].1 - 2.95).abs() < 1e-6);
}

#[test]
fn test_directed_relative_score_inverts_distance_branch() {
    // Dense = Euclidean distances (lower better), sparse = BM25 (higher
    // better). doc1 wins both branches outright; pre-fix min-max gave the
    // NEAREST dense doc the WORST normalized score and doc1/doc2 tied.
    let dense = vec![(1, 0.1), (2, 5.0)];
    let sparse = vec![(1, 9.0), (2, 1.0)];
    let strategy = FusionStrategy::RelativeScore {
        dense_weight: 0.5,
        sparse_weight: 0.5,
    };

    let fused = strategy
        .fuse_with_directions(
            vec![dense, sparse],
            &[
                ScoreDirection::LowerIsBetter,
                ScoreDirection::HigherIsBetter,
            ],
        )
        .expect("fuse");

    assert_eq!(fused[0].0, 1, "doc winning both branches must rank first");
    assert!(
        (fused[0].1 - 1.0).abs() < 1e-6,
        "doc1 normalizes to 1.0 in both branches, got {}",
        fused[0].1
    );
    assert!(
        fused[1].1.abs() < 1e-6,
        "doc2 normalizes to 0.0 in both branches, got {}",
        fused[1].1
    );
}

#[test]
fn test_directed_rank_based_ignores_polarity() {
    // RRF consumes best-first order only: identical output either way.
    let with_dirs = FusionStrategy::rrf_default()
        .fuse_with_directions(distance_branches(), &all_lower(2))
        .expect("fuse");
    let plain = FusionStrategy::rrf_default()
        .fuse(distance_branches())
        .expect("fuse");
    assert_eq!(with_dirs, plain);
    assert_eq!(with_dirs[0].0, 1, "best-ranked doc first");
}

#[test]
fn test_directed_higher_is_better_matches_plain_fuse() {
    let branches = vec![vec![(1, 0.9), (2, 0.4)], vec![(1, 0.8), (2, 0.5)]];
    let with_dirs = FusionStrategy::Average
        .fuse_with_directions(branches.clone(), &[ScoreDirection::HigherIsBetter; 2])
        .expect("fuse");
    let plain = FusionStrategy::Average.fuse(branches).expect("fuse");
    assert_eq!(with_dirs, plain);
}

#[test]
fn test_directed_direction_count_mismatch_rejected() {
    let err = FusionStrategy::Average
        .fuse_with_directions(distance_branches(), &all_lower(1))
        .expect_err("mismatched direction count must be rejected");
    assert!(matches!(
        err,
        FusionError::DirectionCountMismatch {
            directions: 1,
            branches: 2
        }
    ));
}

// =============================================================================
// `fused_direction`: the polarity of what `fuse_with_directions` returns, so a
// caller (the Python integrations' similarity mapping) reads it from core
// instead of keeping its own list of score-space strategies.
// =============================================================================

fn every_strategy() -> Vec<FusionStrategy> {
    vec![
        FusionStrategy::Average,
        FusionStrategy::Maximum,
        FusionStrategy::rrf_default(),
        FusionStrategy::weighted(0.6, 0.3, 0.1).expect("weights"),
        FusionStrategy::relative_score(0.5, 0.5).expect("weights"),
        FusionStrategy::weighted_rrf(vec![1.0, 1.0], 60.0).expect("weights"),
    ]
}

#[test]
fn test_fused_direction_keeps_metric_units_only_for_score_space_strategies_over_distances() {
    for strategy in every_strategy() {
        let keeps_units = matches!(
            strategy,
            FusionStrategy::Average | FusionStrategy::Maximum | FusionStrategy::Weighted { .. }
        );
        let expected = if keeps_units {
            ScoreDirection::LowerIsBetter
        } else {
            ScoreDirection::HigherIsBetter
        };
        assert_eq!(
            strategy.fused_direction(&all_lower(2)),
            expected,
            "{strategy:?}"
        );
    }
}

#[test]
fn test_fused_direction_is_higher_is_better_unless_every_branch_is_a_distance() {
    let mixed = [
        ScoreDirection::LowerIsBetter,
        ScoreDirection::HigherIsBetter,
    ];
    for strategy in every_strategy() {
        for directions in [&[ScoreDirection::HigherIsBetter; 2][..], &mixed, &[]] {
            assert_eq!(
                strategy.fused_direction(directions),
                ScoreDirection::HigherIsBetter,
                "{strategy:?} over {directions:?}"
            );
        }
    }
}

#[test]
fn test_fused_direction_describes_the_fused_output() {
    // The declared direction is the order the fused list is sorted in:
    // best-first ascending for a distance, descending otherwise.
    for strategy in every_strategy() {
        let fused = strategy
            .fuse_with_directions(distance_branches(), &all_lower(2))
            .expect("fuse");
        assert_eq!(fused[0].0, 1, "{strategy:?}: nearest document first");
        let ascending = fused[0].1 <= fused[1].1;
        let lower_is_better =
            strategy.fused_direction(&all_lower(2)) == ScoreDirection::LowerIsBetter;
        assert_eq!(ascending, lower_is_better, "{strategy:?}: {fused:?}");
    }
}

// =============================================================================
// Canonical `Weighted` default constants (issue #1545: single-source the
// default weights so WASM and velesdb_common cannot drift from core).
// =============================================================================

#[test]
fn test_default_weighted_constants_sum_to_one() {
    let sum =
        DEFAULT_WEIGHTED_AVG_WEIGHT + DEFAULT_WEIGHTED_MAX_WEIGHT + DEFAULT_WEIGHTED_HIT_WEIGHT;
    assert!(
        (sum - 1.0).abs() < 0.001,
        "canonical default weights must sum to 1.0, got {sum}"
    );
}

#[test]
fn test_default_weighted_constants_values() {
    // Pin the canonical values so an accidental edit is caught immediately.
    // These match the values already documented/used across the Python
    // bindings (`FusionStrategy.weighted` doctest/README) and the
    // `velesdb_common` fusion builder default.
    assert!((DEFAULT_WEIGHTED_AVG_WEIGHT - 0.6).abs() < f32::EPSILON);
    assert!((DEFAULT_WEIGHTED_MAX_WEIGHT - 0.3).abs() < f32::EPSILON);
    assert!((DEFAULT_WEIGHTED_HIT_WEIGHT - 0.1).abs() < f32::EPSILON);
}

#[test]
fn test_weighted_default_constructor_matches_constants() {
    let strategy = FusionStrategy::weighted_default();
    assert_eq!(
        strategy,
        FusionStrategy::Weighted {
            avg_weight: DEFAULT_WEIGHTED_AVG_WEIGHT,
            max_weight: DEFAULT_WEIGHTED_MAX_WEIGHT,
            hit_weight: DEFAULT_WEIGHTED_HIT_WEIGHT,
        }
    );
}

// =============================================================================
// `min_max_normalize` public API (issue #1545: exported so velesdb-wasm's
// relative-score fusion can delegate instead of duplicating the math).
// =============================================================================

#[test]
fn test_min_max_normalize_is_publicly_reusable() {
    let branch = vec![(1u64, 0.9), (2u64, 0.1), (3u64, 0.5)];
    let normalized = min_max_normalize(&branch);
    assert!((normalized[&1] - 1.0).abs() < 1e-6);
    assert!((normalized[&2] - 0.0).abs() < 1e-6);
    assert!((normalized[&3] - 0.5).abs() < 1e-6);
}

#[test]
fn test_min_max_normalize_equal_scores_default_half() {
    let branch = vec![(1u64, 0.7), (2u64, 0.7)];
    let normalized = min_max_normalize(&branch);
    assert!((normalized[&1] - 0.5).abs() < 1e-6);
    assert!((normalized[&2] - 0.5).abs() < 1e-6);
}

#[test]
fn test_min_max_normalize_empty_branch() {
    let branch: Vec<(u64, f32)> = vec![];
    assert!(min_max_normalize(&branch).is_empty());
}

#[test]
fn test_min_max_normalize_repeated_id_keeps_its_best_score() {
    // The later, worse `(1, 0.1)` must neither overwrite doc 1's best score
    // nor stretch the range the other documents are normalized against.
    let branch = vec![(1u64, 0.9), (2u64, 0.5), (3u64, 0.3), (1u64, 0.1)];
    let normalized = min_max_normalize(&branch);
    assert_eq!(normalized.len(), 3);
    assert!((normalized[&1] - 1.0).abs() < 1e-6);
    assert!((normalized[&2] - (0.2 / 0.6)).abs() < 1e-6);
    assert!((normalized[&3] - 0.0).abs() < 1e-6);
}

#[test]
fn test_min_max_normalize_finite_range_wider_than_f32_max() {
    // `f32::MAX - -f32::MAX` overflows `f32`; the top score must still be 1.0,
    // not `inf / inf` = NaN.
    let branch = vec![(1u64, f32::MAX), (2u64, -f32::MAX), (3u64, 0.0)];
    let normalized = min_max_normalize(&branch);
    assert!((normalized[&1] - 1.0).abs() < 1e-6, "{normalized:?}");
    assert!(normalized[&2].abs() < 1e-6, "{normalized:?}");
    assert!((normalized[&3] - 0.5).abs() < 1e-6);
}

#[test]
fn test_relative_score_ranks_best_first_across_an_extreme_range() {
    let strategy = FusionStrategy::relative_score(0.5, 0.5).expect("weights");
    let fused = strategy
        .fuse(vec![vec![(1, f32::MAX), (2, -f32::MAX)], vec![]])
        .expect("fuse");
    assert_eq!(fused[0].0, 1, "the top score ranks first: {fused:?}");
    assert!(fused.iter().all(|(_, s)| s.is_finite()), "{fused:?}");
}

#[test]
fn test_relative_score_repeated_id_ranks_by_its_best_score() {
    let strategy = FusionStrategy::relative_score(0.5, 0.5).expect("weights");
    let fused = strategy
        .fuse(vec![vec![(1, 0.9), (2, 0.5), (1, 0.1)], vec![]])
        .expect("fuse");
    assert_eq!(
        fused[0].0, 1,
        "doc 1's best score ranks it first: {fused:?}"
    );
    assert!((fused[0].1 - 0.5).abs() < 1e-6);
}

#[test]
fn test_relative_score_repeated_id_on_a_distance_branch_keeps_the_nearest() {
    let strategy = FusionStrategy::relative_score(0.5, 0.5).expect("weights");
    let fused = strategy
        .fuse_with_directions(
            vec![vec![(1, 0.1), (2, 0.5), (1, 0.9)], vec![]],
            &[
                ScoreDirection::LowerIsBetter,
                ScoreDirection::HigherIsBetter,
            ],
        )
        .expect("fuse");
    assert_eq!(fused[0].0, 1, "doc 1's nearest distance wins: {fused:?}");
}

// =============================================================================
// Test helpers
// =============================================================================

/// Creates sample search results for testing.
/// Each inner Vec represents results from one query: `Vec<(doc_id, score)>`
fn sample_results() -> Vec<Vec<(u64, f32)>> {
    vec![
        // Query 1 results
        vec![(1, 0.95), (2, 0.85), (3, 0.75), (4, 0.65)],
        // Query 2 results
        vec![(2, 0.90), (1, 0.80), (5, 0.70), (3, 0.60)],
        // Query 3 results
        vec![(1, 0.92), (3, 0.82), (2, 0.72), (6, 0.62)],
    ]
}

/// Results where documents appear in different subsets of queries.
fn partial_overlap_results() -> Vec<Vec<(u64, f32)>> {
    vec![
        vec![(1, 0.9), (2, 0.8)],   // Doc 1, 2
        vec![(2, 0.85), (3, 0.75)], // Doc 2, 3
        vec![(3, 0.8), (4, 0.7)],   // Doc 3, 4
    ]
}

/// Single query results (edge case).
fn single_query_results() -> Vec<Vec<(u64, f32)>> {
    vec![vec![(1, 0.95), (2, 0.85), (3, 0.75)]]
}

/// Empty results (edge case).
fn empty_results() -> Vec<Vec<(u64, f32)>> {
    vec![]
}

/// Results with empty queries.
fn results_with_empty_query() -> Vec<Vec<(u64, f32)>> {
    vec![
        vec![(1, 0.9), (2, 0.8)],
        vec![], // Empty query
        vec![(1, 0.85), (3, 0.75)],
    ]
}

// =============================================================================
// AC1: FusionStrategy::Average tests
// =============================================================================

#[test]
fn test_average_basic() {
    let strategy = FusionStrategy::Average;
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // Doc 1 appears in all 3 queries: (0.95 + 0.80 + 0.92) / 3 = 0.89
    // Doc 2 appears in all 3 queries: (0.85 + 0.90 + 0.72) / 3 = 0.823...
    // Doc 3 appears in all 3 queries: (0.75 + 0.60 + 0.82) / 3 = 0.723...

    assert!(!fused.is_empty());

    // Check doc 1 is present and has correct average
    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!(
        (doc1.1 - 0.89).abs() < 0.01,
        "Doc 1 avg should be ~0.89, got {}",
        doc1.1
    );

    // Results should be sorted by score descending
    for i in 1..fused.len() {
        assert!(
            fused[i - 1].1 >= fused[i].1,
            "Results should be sorted descending"
        );
    }
}

#[test]
fn test_average_partial_overlap() {
    let strategy = FusionStrategy::Average;
    let results = partial_overlap_results();

    let fused = strategy.fuse(results).unwrap();

    // Doc 1: only in query 1 → 0.9 / 1 = 0.9
    // Doc 2: in query 1 and 2 → (0.8 + 0.85) / 2 = 0.825
    // Doc 3: in query 2 and 3 → (0.75 + 0.8) / 2 = 0.775
    // Doc 4: only in query 3 → 0.7 / 1 = 0.7

    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!((doc1.1 - 0.9).abs() < 0.01);

    let doc2 = fused.iter().find(|(id, _)| *id == 2).unwrap();
    assert!((doc2.1 - 0.825).abs() < 0.01);
}

#[test]
fn test_average_single_query() {
    let strategy = FusionStrategy::Average;
    let results = single_query_results();

    let fused = strategy.fuse(results).unwrap();

    // Single query: average = original scores
    assert_eq!(fused.len(), 3);
    assert!((fused[0].1 - 0.95).abs() < 0.001);
}

#[test]
fn test_average_empty_input() {
    let strategy = FusionStrategy::Average;
    let results = empty_results();

    let fused = strategy.fuse(results).unwrap();
    assert!(fused.is_empty());
}

#[test]
fn test_average_with_empty_query() {
    let strategy = FusionStrategy::Average;
    let results = results_with_empty_query();

    let fused = strategy.fuse(results).unwrap();

    // Should handle empty queries gracefully
    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!(
        (doc1.1 - 0.875).abs() < 0.01,
        "doc1 avg must be ~0.875 = (0.9+0.85)/2 — the empty query must NOT count toward the denominator, got {}",
        doc1.1
    );
}

// =============================================================================
// AC2: FusionStrategy::Maximum tests
// =============================================================================

#[test]
fn test_maximum_basic() {
    let strategy = FusionStrategy::Maximum;
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // Doc 1: max(0.95, 0.80, 0.92) = 0.95
    // Doc 2: max(0.85, 0.90, 0.72) = 0.90
    // Doc 3: max(0.75, 0.60, 0.82) = 0.82

    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!(
        (doc1.1 - 0.95).abs() < 0.001,
        "Doc 1 max should be 0.95, got {}",
        doc1.1
    );

    let doc2 = fused.iter().find(|(id, _)| *id == 2).unwrap();
    assert!(
        (doc2.1 - 0.90).abs() < 0.001,
        "Doc 2 max should be 0.90, got {}",
        doc2.1
    );

    // Sorted descending
    for i in 1..fused.len() {
        assert!(fused[i - 1].1 >= fused[i].1);
    }
}

#[test]
fn test_maximum_partial_overlap() {
    let strategy = FusionStrategy::Maximum;
    let results = partial_overlap_results();

    let fused = strategy.fuse(results).unwrap();

    // Doc 2: max(0.8, 0.85) = 0.85
    let doc2 = fused.iter().find(|(id, _)| *id == 2).unwrap();
    assert!((doc2.1 - 0.85).abs() < 0.001);
}

#[test]
fn test_maximum_single_query() {
    let strategy = FusionStrategy::Maximum;
    let results = single_query_results();

    let fused = strategy.fuse(results).unwrap();

    // Single query: max = original scores
    assert_eq!(fused.len(), 3);
    assert!((fused[0].1 - 0.95).abs() < 0.001);
}

// =============================================================================
// AC3: FusionStrategy::RRF tests
// =============================================================================

#[test]
fn test_rrf_basic() {
    let strategy = FusionStrategy::RRF { k: 60 };
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // RRF formula: score = Σ 1/(k + rank)
    // Doc 1: rank 1 in Q1, rank 2 in Q2, rank 1 in Q3
    //        1/(60+1) + 1/(60+2) + 1/(60+1) = 0.01639 + 0.01613 + 0.01639 = 0.04891

    assert!(!fused.is_empty());

    // Doc 1 should have high score (appears high in all queries)
    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!(
        doc1.1 > 0.04,
        "Doc 1 RRF score should be > 0.04, got {}",
        doc1.1
    );

    // Sorted descending
    for i in 1..fused.len() {
        assert!(fused[i - 1].1 >= fused[i].1);
    }
}

#[test]
fn test_rrf_k_parameter() {
    let results = sample_results();

    // Lower k = more weight to top ranks
    let strategy_low_k = FusionStrategy::RRF { k: 1 };
    let strategy_high_k = FusionStrategy::RRF { k: 100 };

    let fused_low = strategy_low_k.fuse(results.clone()).unwrap();
    let fused_high = strategy_high_k.fuse(results).unwrap();

    // With lower k, scores should be higher overall
    let doc1_low = fused_low.iter().find(|(id, _)| *id == 1).unwrap();
    let doc1_high = fused_high.iter().find(|(id, _)| *id == 1).unwrap();

    assert!(
        doc1_low.1 > doc1_high.1,
        "Lower k should yield higher scores"
    );
}

#[test]
fn test_rrf_default_k() {
    // Default k=60 is standard in literature
    let strategy = FusionStrategy::rrf_default();

    match strategy {
        FusionStrategy::RRF { k } => assert_eq!(k, 60),
        _ => panic!("Expected RRF variant"),
    }
}

#[test]
fn test_rrf_single_query() {
    let strategy = FusionStrategy::RRF { k: 60 };
    let results = single_query_results();

    let fused = strategy.fuse(results).unwrap();

    // Single query: RRF based on single ranking
    assert_eq!(fused.len(), 3);

    // First doc should have highest RRF score
    assert!(fused[0].1 > fused[1].1);
}

// =============================================================================
// AC4: FusionStrategy::Weighted tests
// =============================================================================

#[test]
fn test_weighted_basic() {
    let strategy = FusionStrategy::Weighted {
        avg_weight: 0.6,
        max_weight: 0.3,
        hit_weight: 0.1,
    };
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // Doc 1: avg=0.89, max=0.95, hits=3/3=1.0
    // score = 0.6*0.89 + 0.3*0.95 + 0.1*1.0 = 0.534 + 0.285 + 0.1 = 0.919

    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    assert!(
        (doc1.1 - 0.919).abs() < 0.02,
        "Doc 1 weighted should be ~0.919, got {}",
        doc1.1
    );

    // Sorted descending
    for i in 1..fused.len() {
        assert!(fused[i - 1].1 >= fused[i].1);
    }
}

#[test]
fn test_weighted_partial_overlap() {
    let strategy = FusionStrategy::Weighted {
        avg_weight: 0.6,
        max_weight: 0.3,
        hit_weight: 0.1,
    };
    let results = partial_overlap_results(); // 3 queries

    let fused = strategy.fuse(results).unwrap();

    // Doc 1: avg=0.9, max=0.9, hits=1/3=0.333
    // score = 0.6*0.9 + 0.3*0.9 + 0.1*0.333 = 0.54 + 0.27 + 0.0333 = 0.8433

    // Doc 2: avg=0.825, max=0.85, hits=2/3=0.667
    // score = 0.6*0.825 + 0.3*0.85 + 0.1*0.667 = 0.495 + 0.255 + 0.0667 = 0.8167

    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    let doc2 = fused.iter().find(|(id, _)| *id == 2).unwrap();

    // Doc 1 should rank higher due to higher avg/max despite lower hit count
    assert!(doc1.1 > doc2.1);
}

#[test]
fn test_weighted_validation_sum_to_one() {
    // Weights must sum to 1.0
    let result = FusionStrategy::weighted(0.5, 0.3, 0.1);
    assert!(result.is_err(), "Weights summing to 0.9 should fail");

    let result = FusionStrategy::weighted(0.6, 0.3, 0.1);
    assert!(result.is_ok(), "Weights summing to 1.0 should succeed");

    let result = FusionStrategy::weighted(0.5, 0.5, 0.1);
    assert!(result.is_err(), "Weights summing to 1.1 should fail");
}

#[test]
fn test_weighted_validation_non_negative() {
    let result = FusionStrategy::weighted(-0.1, 0.6, 0.5);
    assert!(result.is_err(), "Negative weights should fail");
}

#[test]
fn test_weighted_zero_hit_weight() {
    // hit_weight = 0 is valid (only use avg and max)
    let strategy = FusionStrategy::Weighted {
        avg_weight: 0.7,
        max_weight: 0.3,
        hit_weight: 0.0,
    };
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();
    let doc1 = fused.iter().find(|(id, _)| *id == 1).unwrap();
    // hit_weight=0 ⇒ score omits hit_ratio: 0.7*avg(0.89) + 0.3*max(0.95) = 0.908
    assert!(
        (doc1.1 - 0.908).abs() < 0.02,
        "Doc 1 weighted (hit_weight=0) should be ~0.908, got {}",
        doc1.1
    );
}

// =============================================================================
// Edge cases and error handling
// =============================================================================

#[test]
fn test_fuse_preserves_all_documents() {
    let strategy = FusionStrategy::Average;
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // All unique doc IDs should be present: 1, 2, 3, 4, 5, 6
    let ids: std::collections::HashSet<u64> = fused.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
    assert!(ids.contains(&3));
    assert!(ids.contains(&4));
    assert!(ids.contains(&5));
    assert!(ids.contains(&6));
}

#[test]
fn test_fuse_handles_duplicate_ids_in_same_query() {
    let strategy = FusionStrategy::Average;
    let results = vec![
        vec![(1, 0.9), (1, 0.8), (2, 0.7)], // Doc 1 appears twice (should take best)
    ];

    let fused = strategy.fuse(results).unwrap();

    // Doc 1 should appear once with the best score
    let doc1_count = fused.iter().filter(|(id, _)| *id == 1).count();
    assert_eq!(doc1_count, 1, "Doc 1 should appear exactly once");
}

#[test]
fn test_fuse_score_bounds() {
    let strategy = FusionStrategy::Average;
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    // All scores should be in [0, 1] range for Average
    for (_, score) in &fused {
        assert!(
            *score >= 0.0 && *score <= 1.0,
            "Score {score} out of bounds"
        );
    }
}

#[test]
fn test_rrf_scores_are_positive() {
    let strategy = FusionStrategy::RRF { k: 60 };
    let results = sample_results();

    let fused = strategy.fuse(results).unwrap();

    for (_, score) in &fused {
        assert!(*score > 0.0, "RRF score should be positive");
    }
}

// =============================================================================
// AC5: FusionStrategy::RelativeScore tests
// =============================================================================

#[test]
fn test_rsf_normalization() {
    // Test min-max normalization on known inputs
    let strategy = FusionStrategy::relative_score(0.5, 0.5).unwrap();

    // Dense: scores 1.0, 2.0, 3.0 -> normalized 0.0, 0.5, 1.0
    // Sparse: scores 10.0, 20.0 -> normalized 0.0, 1.0
    let results = vec![
        vec![(1, 1.0_f32), (2, 2.0), (3, 3.0)], // dense
        vec![(2, 10.0_f32), (4, 20.0)],         // sparse
    ];

    let fused = strategy.fuse(results).unwrap();

    // doc 3: dense_norm=1.0, sparse=missing(0) -> 0.5*1.0 + 0.5*0.0 = 0.5
    // doc 4: dense=missing(0), sparse_norm=1.0 -> 0.5*0.0 + 0.5*1.0 = 0.5
    // doc 2: dense_norm=0.5, sparse_norm=0.0 -> 0.5*0.5 + 0.5*0.0 = 0.25
    // doc 1: dense_norm=0.0, sparse=missing(0) -> 0.0
    let find = |id: u64| fused.iter().find(|(i, _)| *i == id).unwrap().1;
    assert!((find(3) - 0.5).abs() < 1e-5);
    assert!((find(4) - 0.5).abs() < 1e-5);
    assert!((find(2) - 0.25).abs() < 1e-5);
    assert!((find(1) - 0.0).abs() < 1e-5);
}

#[test]
fn test_rsf_normalization_equal_scores() {
    // Edge case: all scores equal -> all get 0.5
    let strategy = FusionStrategy::relative_score(0.5, 0.5).unwrap();
    let results = vec![
        vec![(1, 5.0_f32), (2, 5.0), (3, 5.0)],
        vec![(1, 3.0_f32), (4, 3.0)],
    ];

    let fused = strategy.fuse(results).unwrap();
    let find = |id: u64| fused.iter().find(|(i, _)| *i == id).unwrap().1;

    // Dense all 0.5, sparse all 0.5
    // doc 1: 0.5*0.5 + 0.5*0.5 = 0.5
    // doc 2: 0.5*0.5 + 0.5*0.0 = 0.25
    // doc 4: 0.5*0.0 + 0.5*0.5 = 0.25
    assert!((find(1) - 0.5).abs() < 1e-5);
    assert!((find(2) - 0.25).abs() < 1e-5);
    assert!((find(4) - 0.25).abs() < 1e-5);
}

#[test]
fn test_rsf_fuse_two_branches() {
    // Weighted combination: dense=0.7, sparse=0.3
    let strategy = FusionStrategy::relative_score(0.7, 0.3).unwrap();
    let results = vec![
        vec![(1, 10.0_f32), (2, 8.0), (3, 6.0)], // dense
        vec![(3, 5.0_f32), (4, 3.0), (1, 1.0)],  // sparse
    ];

    let fused = strategy.fuse(results).unwrap();

    // Dense norm: 1->1.0, 2->0.5, 3->0.0
    // Sparse norm: 3->1.0, 4->0.5, 1->0.0
    // doc 1: 0.7*1.0 + 0.3*0.0 = 0.7
    // doc 3: 0.7*0.0 + 0.3*1.0 = 0.3
    // doc 2: 0.7*0.5 + 0.3*0.0 = 0.35
    // doc 4: 0.7*0.0 + 0.3*0.5 = 0.15
    assert_eq!(fused[0].0, 1); // 0.7
    assert_eq!(fused[1].0, 2); // 0.35
    assert_eq!(fused[2].0, 3); // 0.3
    assert_eq!(fused[3].0, 4); // 0.15
}

#[test]
fn test_rsf_single_branch_empty() {
    // Dense empty -> only sparse results pass through
    let strategy = FusionStrategy::relative_score(0.5, 0.5).unwrap();
    let results = vec![
        vec![],                                 // empty dense
        vec![(1, 5.0_f32), (2, 3.0), (3, 1.0)], // sparse
    ];

    let fused = strategy.fuse(results).unwrap();
    assert_eq!(fused.len(), 3);
    // All sparse-only: dense is 0.0
    // Sparse norm: 1->1.0, 2->0.5, 3->0.0
    // doc 1: 0.5*0.0 + 0.5*1.0 = 0.5
    // doc 2: 0.5*0.0 + 0.5*0.5 = 0.25
    // doc 3: 0.5*0.0 + 0.5*0.0 = 0.0
    assert_eq!(fused[0].0, 1);
    assert!((fused[0].1 - 0.5).abs() < 1e-5);
}

#[test]
fn test_rsf_validation_negative_weight() {
    let result = FusionStrategy::relative_score(-0.1, 1.1);
    assert!(result.is_err());
}

#[test]
fn test_rsf_validation_sum_not_one() {
    let result = FusionStrategy::relative_score(0.3, 0.3);
    assert!(result.is_err());
}

#[test]
fn test_weighted_fuse_rejects_invalid_weight_sum_from_literal() {
    // Direct enum-literal construction bypasses `FusionStrategy::weighted()`,
    // so the validating constructor cannot guard against unnormalized weights.
    // The fuse path must reject a weight sum that is not 1.0.
    let strategy = FusionStrategy::Weighted {
        avg_weight: 0.9,
        max_weight: 0.9,
        hit_weight: 0.9,
    };
    let results = vec![vec![(1_u64, 1.0_f32)]];
    let result = strategy.fuse(results);
    assert!(
        matches!(result, Err(FusionError::InvalidWeightSum { .. })),
        "Weighted fuse must reject weights that do not sum to 1.0, got {result:?}"
    );
}

#[test]
fn test_weighted_fuse_rejects_negative_weight_from_literal() {
    let strategy = FusionStrategy::Weighted {
        avg_weight: -0.5,
        max_weight: 0.75,
        hit_weight: 0.75,
    };
    let results = vec![vec![(1_u64, 1.0_f32)]];
    let result = strategy.fuse(results);
    assert!(
        matches!(result, Err(FusionError::NegativeWeight { .. })),
        "Weighted fuse must reject negative weights, got {result:?}"
    );
}

#[test]
fn test_rsf_fuse_rejects_invalid_weight_sum_from_literal() {
    let strategy = FusionStrategy::RelativeScore {
        dense_weight: 0.3,
        sparse_weight: 0.3,
    };
    let results = vec![vec![(1_u64, 1.0_f32)], vec![(2_u64, 1.0_f32)]];
    let result = strategy.fuse(results);
    assert!(
        matches!(result, Err(FusionError::InvalidWeightSum { .. })),
        "RelativeScore fuse must reject weights that do not sum to 1.0, got {result:?}"
    );
}

#[test]
fn test_rsf_fuse_rejects_negative_weight_from_literal() {
    let strategy = FusionStrategy::RelativeScore {
        dense_weight: -0.1,
        sparse_weight: 1.1,
    };
    let results = vec![vec![(1_u64, 1.0_f32)], vec![(2_u64, 1.0_f32)]];
    let result = strategy.fuse(results);
    assert!(
        matches!(result, Err(FusionError::NegativeWeight { .. })),
        "RelativeScore fuse must reject negative weights, got {result:?}"
    );
}

/// Beyond two branches RSF weighs every branch equally (`1/N`): each is
/// min-max normalized, a document absent from a branch gets `0` from it, and
/// no branch is dropped (D005: branches beyond index 1 used to be ignored).
#[test]
fn test_rsf_fuses_every_branch_with_equal_weights_beyond_two() {
    let strategy = FusionStrategy::relative_score(0.5, 0.5).unwrap();
    let three_branches = vec![
        vec![(1_u64, 10.0_f32), (2, 8.0)],
        vec![(2_u64, 5.0_f32), (3, 3.0)],
        vec![(4_u64, 99.0_f32), (1, 0.0)],
    ];

    let fused = strategy.fuse(three_branches).unwrap();
    let score = |id: u64| {
        fused
            .iter()
            .find(|(i, _)| *i == id)
            .map_or_else(|| panic!("doc {id} must be fused"), |(_, s)| *s)
    };
    // Normalized: b0 {1: 1, 2: 0}, b1 {2: 1, 3: 0}, b2 {4: 1, 1: 0}.
    let third = 1.0 / 3.0;
    assert!((score(1) - third).abs() < 1e-5, "doc 1: {}", score(1));
    assert!((score(2) - third).abs() < 1e-5, "doc 2: {}", score(2));
    assert!(score(3).abs() < 1e-5, "doc 3: {}", score(3));
    assert!((score(4) - third).abs() < 1e-5, "doc 4: {}", score(4));
}

/// Unequal RSF weights name a dense and a sparse branch: more branches are
/// refused rather than silently weighed some other way.
#[test]
fn test_rsf_refuses_unequal_weights_beyond_two_branches() {
    let strategy = FusionStrategy::relative_score(0.8, 0.2).unwrap();
    let three = vec![vec![(1_u64, 1.0_f32)], vec![(2, 1.0)], vec![(3, 1.0)]];
    assert_eq!(
        strategy.fuse(three),
        Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches: 3
        })
    );
}

// =============================================================================
// WeightedRRF tests (EPIC-040)
// =============================================================================

#[test]
fn test_weighted_rrf_basic_two_branches() {
    let strategy = FusionStrategy::weighted_rrf(vec![0.7, 0.3], 60.0).unwrap();
    // Branch 0: doc 1 rank 0, doc 2 rank 1
    // Branch 1: doc 2 rank 0, doc 3 rank 1
    let results = vec![
        vec![(1u64, 0.9), (2u64, 0.8)],
        vec![(2u64, 0.85), (3u64, 0.7)],
    ];
    let fused = strategy.fuse(results).unwrap();

    // doc 1: 0.7/(0+60) = 0.01167
    // doc 2: 0.7/(1+60) + 0.3/(0+60) = 0.01148 + 0.005 = 0.01648
    // doc 3: 0.3/(1+60) = 0.00492
    // Expected order: doc2 > doc1 > doc3
    assert_eq!(fused[0].0, 2, "doc2 highest (appears in both branches)");
    assert_eq!(fused[1].0, 1, "doc1 second");
    assert_eq!(fused[2].0, 3, "doc3 last");
}

#[test]
fn test_weighted_rrf_scores_use_zero_based_ranks() {
    let strategy = FusionStrategy::weighted_rrf(vec![1.0], 60.0).unwrap();
    let results = vec![vec![(10u64, 0.0), (20u64, 0.0), (30u64, 0.0)]];
    let fused = strategy.fuse(results).unwrap();

    // rank 0: 1.0/60  rank 1: 1.0/61  rank 2: 1.0/62
    let score_10 = fused.iter().find(|(id, _)| *id == 10).unwrap().1;
    let score_20 = fused.iter().find(|(id, _)| *id == 20).unwrap().1;
    let score_30 = fused.iter().find(|(id, _)| *id == 30).unwrap().1;

    assert!((score_10 - 1.0 / 60.0).abs() < 1e-6, "rank-0 score");
    assert!((score_20 - 1.0 / 61.0).abs() < 1e-6, "rank-1 score");
    assert!((score_30 - 1.0 / 62.0).abs() < 1e-6, "rank-2 score");
}

#[test]
fn test_weighted_rrf_weight_count_mismatch_is_error() {
    let strategy = FusionStrategy::weighted_rrf(vec![0.5, 0.5], 60.0).unwrap();
    let results = vec![vec![(1u64, 0.9)]]; // 1 branch but 2 weights
    let err = strategy.fuse(results).unwrap_err();
    assert!(
        matches!(
            err,
            FusionError::WeightCountMismatch {
                weights: 2,
                branches: 1
            }
        ),
        "unexpected error: {err}"
    );
}

#[test]
fn test_weighted_rrf_negative_weight_rejected_at_construction() {
    let err = FusionStrategy::weighted_rrf(vec![0.7, -0.3], 60.0).unwrap_err();
    assert!(matches!(err, FusionError::NegativeWeight { .. }));
}

#[test]
fn test_weighted_rrf_zero_k_rejected_at_construction() {
    let err = FusionStrategy::weighted_rrf(vec![0.5, 0.5], 0.0).unwrap_err();
    assert!(matches!(err, FusionError::NegativeWeight { .. }));
}

#[test]
fn test_weighted_rrf_enum_literal_zero_k_rejected_at_fuse() {
    // Direct enum-literal construction bypasses the `weighted_rrf()`
    // constructor: fuse() must revalidate, or k=0 with a rank-0 hit would
    // produce an infinite score.
    let strategy = FusionStrategy::WeightedRRF {
        weights: vec![1.0],
        k: 0.0,
    };
    let err = strategy.fuse(vec![vec![(1u64, 0.9)]]).unwrap_err();
    assert!(matches!(err, FusionError::NegativeWeight { .. }));
}

#[test]
fn test_weighted_rrf_enum_literal_negative_weight_rejected_at_fuse() {
    let strategy = FusionStrategy::WeightedRRF {
        weights: vec![-0.5],
        k: 60.0,
    };
    let err = strategy.fuse(vec![vec![(1u64, 0.9)]]).unwrap_err();
    assert!(matches!(err, FusionError::NegativeWeight { .. }));
}

#[test]
fn test_weighted_rrf_empty_branches_returns_empty() {
    let strategy = FusionStrategy::weighted_rrf(vec![], 60.0).unwrap();
    let fused = strategy.fuse(vec![]).unwrap();
    assert!(fused.is_empty());
}

#[test]
fn test_weighted_rrf_duplicate_ids_within_branch_use_best_rank() {
    // Doc 99 appears twice in branch 0; only rank 0 should count.
    let strategy = FusionStrategy::weighted_rrf(vec![1.0], 60.0).unwrap();
    let results = vec![vec![(99u64, 0.9), (99u64, 0.1)]];
    let fused = strategy.fuse(results).unwrap();
    // Should appear once with score = 1.0/60 (rank 0)
    assert_eq!(fused.len(), 1);
    assert!((fused[0].1 - 1.0 / 60.0).abs() < 1e-6);
}

#[test]
fn test_weighted_rrf_doc_absent_from_branch_contributes_zero() {
    // Doc 5 only in branch 1, doc 7 only in branch 0.
    let strategy = FusionStrategy::weighted_rrf(vec![0.6, 0.4], 60.0).unwrap();
    let results = vec![vec![(7u64, 0.9)], vec![(5u64, 0.9)]];
    let fused = strategy.fuse(results).unwrap();

    let score_7 = fused.iter().find(|(id, _)| *id == 7).unwrap().1;
    let score_5 = fused.iter().find(|(id, _)| *id == 5).unwrap().1;
    // doc7: 0.6/60  doc5: 0.4/60  → doc7 wins
    assert!((score_7 - 0.6 / 60.0).abs() < 1e-6);
    assert!((score_5 - 0.4 / 60.0).abs() < 1e-6);
    assert!(score_7 > score_5);
}

#[test]
fn test_weighted_rrf_result_sorted_descending() {
    let strategy = FusionStrategy::weighted_rrf(vec![0.5, 0.5], 60.0).unwrap();
    let results = vec![
        vec![(1u64, 0.9), (2u64, 0.8), (3u64, 0.7)],
        vec![(3u64, 0.95), (1u64, 0.85), (2u64, 0.75)],
    ];
    let fused = strategy.fuse(results).unwrap();
    for w in fused.windows(2) {
        assert!(w[0].1 >= w[1].1, "results must be sorted descending");
    }
}

#[test]
fn test_weighted_rrf_unequal_weights_change_ranking() {
    // With equal weights doc1 (rank 0 in both) > doc2.
    // With heavy weight on branch 1 where doc2 is rank 0, ranking may change.
    let equal = FusionStrategy::weighted_rrf(vec![0.5, 0.5], 60.0).unwrap();
    let biased = FusionStrategy::weighted_rrf(vec![0.1, 0.9], 60.0).unwrap();
    let results = vec![
        vec![(1u64, 0.9), (2u64, 0.5)], // branch 0: doc1 best
        vec![(2u64, 0.9), (1u64, 0.5)], // branch 1: doc2 best
    ];
    let fused_equal = equal.fuse(results.clone()).unwrap();
    let fused_biased = biased.fuse(results).unwrap();

    // Equal weights: both docs appear rank-0 in one branch, so scores are symmetric.
    assert!(
        (fused_equal[0].1 - fused_equal[1].1).abs() < f32::EPSILON,
        "equal weights → equal scores"
    );
    // Biased toward branch 1 where doc2 is rank-0 → doc2 wins.
    assert_eq!(fused_biased[0].0, 2, "biased toward branch 1 → doc2 wins");
}

// =============================================================================
// Tie order (#2297): equal fused scores come back by ascending id, whatever
// order the hash map gathering them iterates, which changes from one map to
// the next.
// =============================================================================

const TIED: u64 = 32;

fn ascending_ids() -> Vec<u64> {
    (0..TIED).collect()
}

fn ids(fused: &[(u64, f32)]) -> Vec<u64> {
    fused.iter().map(|&(id, _)| id).collect()
}

#[test]
fn test_score_strategies_order_ties_by_ascending_id() {
    // Every id scores the same in both branches, listed highest id first.
    let branch: Vec<(u64, f32)> = (0..TIED).rev().map(|id| (id, 0.5)).collect();
    for strategy in [
        FusionStrategy::Average,
        FusionStrategy::Maximum,
        FusionStrategy::weighted_default(),
        FusionStrategy::RelativeScore {
            dense_weight: 0.5,
            sparse_weight: 0.5,
        },
    ] {
        let fused = strategy
            .fuse(vec![branch.clone(), branch.clone()])
            .expect("fuse");
        assert_eq!(ids(&fused), ascending_ids(), "{strategy:?}");
    }
}

#[test]
fn test_rank_strategies_order_ties_by_ascending_id() {
    // One branch per id, each id first in its own: every id has the same rank.
    let branches: Vec<Vec<(u64, f32)>> = (0..TIED).rev().map(|id| vec![(id, 1.0)]).collect();
    let branch_count = branches.len();
    for strategy in [
        FusionStrategy::RRF { k: 60 },
        FusionStrategy::WeightedRRF {
            weights: vec![1.0; branch_count],
            k: 60.0,
        },
    ] {
        let fused = strategy.fuse(branches.clone()).expect("fuse");
        assert_eq!(ids(&fused), ascending_ids(), "{strategy:?}");
    }
}

/// `-0.0` and `0.0` are one score, so they tie and the id decides. A
/// mixed-direction fusion produces the pair: it negates a zero distance to
/// `-0.0` next to a zero similarity (#2297 review).
#[test]
fn test_signed_zero_scores_tie_by_ascending_id() {
    let mut sorted = vec![(1, 0.0_f32), (0, -0.0)];
    sort_fused_results(&mut sorted);
    assert_eq!(ids(&sorted), vec![0, 1]);

    let fused = FusionStrategy::Maximum
        .fuse(vec![vec![(0, -0.0)], vec![(1, 0.0)]])
        .expect("fuse");
    assert_eq!(ids(&fused), vec![0, 1]);
}

/// Folding `-0.0` into `0.0` leaves every NaN bit-exact, so NaNs keep
/// `total_cmp`'s order: a signalling NaN still sorts below a quiet one, which
/// `x + 0.0` would reverse by quieting it (#2297 review).
#[test]
fn test_fused_score_cmp_keeps_nan_order() {
    let signalling = f32::from_bits(0x7F80_0001);
    let quiet = f32::from_bits(0x7FC0_0000);
    assert_eq!(
        super::strategy::fused_score_cmp(signalling, quiet),
        signalling.total_cmp(&quiet)
    );
    assert_eq!(
        super::strategy::fused_score_cmp(-quiet, 1.0),
        std::cmp::Ordering::Less
    );
}

// =============================================================================
// WeightedRelativeScore (per-branch RSF weights, D005)
// =============================================================================

/// Each branch is min-max normalized, then weighed by its own weight; a
/// document absent from a branch gets `0` from it.
#[test]
fn test_weighted_rsf_weighs_each_branch_by_its_weight() {
    let strategy = FusionStrategy::weighted_relative_score(vec![0.5, 0.3, 0.2]).unwrap();
    let fused = strategy
        .fuse(vec![
            vec![(1_u64, 10.0_f32), (2, 0.0)],
            vec![(2_u64, 4.0_f32), (3, 2.0)],
            vec![(3_u64, 7.0_f32), (1, 1.0)],
        ])
        .unwrap();
    // Normalized: b0 {1: 1, 2: 0}, b1 {2: 1, 3: 0}, b2 {3: 1, 1: 0}.
    let expected = [(1_u64, 0.5_f32), (2, 0.3), (3, 0.2)];
    assert_eq!(fused.len(), expected.len());
    for ((id, score), (want_id, want)) in fused.iter().zip(expected) {
        assert_eq!(*id, want_id);
        assert!((score - want).abs() < 1e-6, "doc {id}: {score}");
    }
}

#[test]
fn test_weighted_rsf_needs_one_weight_per_branch() {
    let strategy = FusionStrategy::weighted_relative_score(vec![0.5, 0.5]).unwrap();
    assert_eq!(
        strategy.fuse(vec![vec![(1, 1.0)], vec![(2, 1.0)], vec![(3, 1.0)]]),
        Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches: 3
        })
    );
}

#[test]
fn test_weighted_rsf_validates_its_weights() {
    assert!(FusionStrategy::weighted_relative_score(vec![]).is_err());
    assert!(FusionStrategy::weighted_relative_score(vec![0.7, 0.7]).is_err());
    assert!(FusionStrategy::weighted_relative_score(vec![1.5, -0.5]).is_err());
    assert!(FusionStrategy::weighted_relative_score(vec![f32::NAN, 1.0]).is_err());
}

/// A strategy's weights are checked against the branch count even when
/// every branch came back empty: an invalid request fails on an empty
/// collection as it does on a full one.
#[test]
fn test_weight_checks_run_when_every_branch_is_empty() {
    let empty = || vec![Vec::new(), Vec::new(), Vec::new()];
    let unequal = FusionStrategy::relative_score(0.8, 0.2).unwrap();
    assert!(matches!(
        unequal.fuse(empty()),
        Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches: 3
        })
    ));
    let per_branch = FusionStrategy::weighted_relative_score(vec![0.5, 0.5]).unwrap();
    assert!(matches!(
        per_branch.fuse(empty()),
        Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches: 3
        })
    ));
    let rrf = FusionStrategy::weighted_rrf(vec![1.0, 1.0], 60.0).unwrap();
    assert!(matches!(
        rrf.fuse(empty()),
        Err(FusionError::WeightCountMismatch {
            weights: 2,
            branches: 3
        })
    ));
    assert_eq!(
        FusionStrategy::relative_score(0.5, 0.5)
            .unwrap()
            .fuse(empty()),
        Ok(Vec::new())
    );
}
