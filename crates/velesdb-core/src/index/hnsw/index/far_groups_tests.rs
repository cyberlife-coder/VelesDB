//! A group of rows far from a larger one stays within a search's reach.

use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

use crate::distance::DistanceMetric;
use crate::index::hnsw::{HnswIndex, SearchQuality};

/// Rows of the first group, and of the one inserted after it.
const NEAR: u64 = 20;
const FAR: u64 = 2_000;

/// `count` rows of the unit square, `first` to its right, from id `from`.
fn square(draw: &mut StdRng, from: u64, count: u64, first: f32) -> Vec<(u64, [f32; 2])> {
    (from..from + count)
        .map(|id| (id, [first + draw.random::<f32>(), draw.random()]))
        .collect()
}

/// Twenty rows, then two thousand of another group: a search in the middle
/// of the twenty answers with them, whatever the draw.
#[test]
fn a_group_inserted_before_a_larger_one_is_found() {
    for seed in 0..5 {
        let mut draw = StdRng::seed_from_u64(seed);
        let index = HnswIndex::new(2, DistanceMetric::Euclidean).expect("test: index");
        let mut rows = square(&mut draw, 0, NEAR, 0.0);
        rows.extend(square(&mut draw, NEAR, FAR, 3.0));
        for batch in rows.chunks(100) {
            index.insert_batch_parallel(batch.iter().map(|(id, row)| (*id, row.as_slice())));
        }

        let found = index
            .search_with_quality(&[0.5, 0.5], 5, SearchQuality::Balanced)
            .expect("test: search");

        let ids: Vec<u64> = found.iter().map(|hit| hit.id).collect();
        assert!(
            ids.len() == 5 && ids.iter().all(|&id| id < NEAR),
            "seed {seed}: {ids:?}"
        );
    }
}
