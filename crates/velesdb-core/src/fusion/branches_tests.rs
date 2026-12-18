//! The fused-vector count rule every fusing engine shares.

use super::*;

#[test]
fn a_fusion_takes_one_to_max_fused_vectors() {
    for count in [1, MAX_FUSED_VECTORS] {
        assert!(validate_fused_vector_count(count).is_ok(), "{count}");
    }
    let none = validate_fused_vector_count(0).expect_err("test: no vector");
    assert_eq!(
        none.to_string(),
        "[VELES-009] Configuration error: multi_query_search requires at least one vector"
    );
    let over = validate_fused_vector_count(MAX_FUSED_VECTORS + 1).expect_err("test: too many");
    assert_eq!(
        over.to_string(),
        format!(
            "[VELES-009] Configuration error: multi_query_search supports at most \
             {MAX_FUSED_VECTORS} vectors, got {}",
            MAX_FUSED_VECTORS + 1
        )
    );
}

/// Every page within the candidate floor fuses branches of one depth, so it
/// is a window of one ranking; past the floor a branch grows with the page.
#[test]
fn every_page_within_the_floor_fuses_branches_of_one_depth() {
    for depth in [branch_depth, dense_sparse_candidate_k] {
        let floor = depth(CANDIDATE_FLOOR);
        for rows in [0, 1, 10, 50, CANDIDATE_FLOOR] {
            assert_eq!(depth(rows), floor, "{rows} rows");
        }
        assert!(depth(CANDIDATE_FLOOR + 1) > floor);
    }
}

/// One rule sets every candidate depth: the page's depth, at least the
/// floor, times the path's oversampling.
#[test]
fn a_candidate_depth_is_the_floored_page_times_the_oversampling() {
    for (rows, oversampling) in [(0, 4), (1, 2), (CANDIDATE_FLOOR, 5), (1_000, 3)] {
        assert_eq!(
            candidate_depth(rows, oversampling),
            rows.max(CANDIDATE_FLOOR) * oversampling
        );
    }
    assert_eq!(candidate_depth(usize::MAX, 2), usize::MAX);
    assert_eq!(
        branch_depth(1_000),
        candidate_depth(1_000, FUSED_OVERSAMPLING)
    );
    assert_eq!(
        dense_sparse_candidate_k(1_000),
        candidate_depth(1_000, HYBRID_OVERSAMPLING)
    );
}
