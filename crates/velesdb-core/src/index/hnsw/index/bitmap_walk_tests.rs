//! When a walk restricted to a bitmap runs again.

use super::MAX_DEEPER_WALK;
use crate::index::hnsw::index::HnswIndex;
use crate::index::hnsw::native::admitted::{Cut, Sure};
use crate::index::VectorIndex;
use crate::{DistanceMetric, HnswParams, StorageMode};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

const DIMENSION: usize = 32;

/// The row there are copies of.
const COPIED: [f32; DIMENSION] = [1.0; DIMENSION];

/// 10,000 rows, the first 300 of which are copies of one.
fn index(mode: StorageMode, metric: DistanceMetric) -> HnswIndex {
    let mut params = HnswParams::auto(DIMENSION);
    params.storage_mode = mode;
    let index = HnswIndex::with_params(DIMENSION, metric, params).expect("test: index");
    let mut draw = StdRng::seed_from_u64(3);
    for id in 0..10_000 {
        let row: Vec<f32> = (0..DIMENSION).map(|_| draw.random()).collect();
        index.insert(id, if id < 300 { &COPIED } else { &row });
    }
    index
}

/// A walk short of rows runs again when the next is wider. It is not when twice
/// `ef_search` rows are asked for, or as many as `ef_search` by codes, nor after the widest
/// walk: what that one finds is what the search returns, be it short.
#[test]
fn a_walk_short_of_rows_runs_again_when_the_next_is_wider() {
    let (full, sq8) = (
        index(StorageMode::Full, DistanceMetric::Euclidean),
        index(StorageMode::SQ8, DistanceMetric::Euclidean),
    );
    for (ef_search, by_vectors, by_codes) in [
        (50, 0, 0),
        (51, 100, 0),
        (100, 100, 0),
        (101, 100, 100),
        (MAX_DEEPER_WALK - 1, 100, 100),
        (MAX_DEEPER_WALK, 0, 0),
    ] {
        let asked_again_below = |index: &HnswIndex| index.asked_again_below(100, ef_search);
        assert_eq!(asked_again_below(&full), by_vectors, "{ef_search}");
        assert_eq!(asked_again_below(&sq8), by_codes, "{ef_search} by codes");
    }
}

/// One row in ten passes the filter, fewer than are asked for: the last one kept is often
/// the last of the walk. Only copies of it make a tie, and a search go deeper.
#[test]
fn a_filtered_walk_ends_inside_a_tie_among_copies_only() {
    let one_in_ten: roaring::RoaringBitmap = (0..10_000).filter(|id| id % 10 == 0).collect();
    let mut draw = StdRng::seed_from_u64(4);
    let mut apart = || -> Vec<f32> {
        (0..DIMENSION)
            .map(|_| draw.random_range(-1.0..1.0))
            .collect()
    };
    let apart: Vec<Vec<f32>> = (0..50).map(|_| apart()).collect();
    for mode in [StorageMode::Full, StorageMode::SQ8] {
        let index = index(mode, DistanceMetric::Cosine);
        let ends_in_a_tie = |query: &[f32]| {
            let (cut, sure) = (Cut::PastTie(50), Sure::of(0));
            let walked = index.search_hnsw_only_filtered(query, cut, sure, 100, &one_in_ten);
            assert!((1..50).contains(&walked.rows.len()), "{mode:?}");
            walked.cut == walked.rows.last().map(|row| row.score)
        };
        assert!(ends_in_a_tie(&COPIED), "{mode:?}");
        assert!(!apart.iter().any(|query| ends_in_a_tie(query)), "{mode:?}");
    }
}
