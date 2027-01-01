//! Every row stays within a search's reach: those of a group far from a
//! larger one, beside copies of far rows, or beside a longer row.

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

fn built<R: AsRef<[f32]>>(metric: DistanceMetric, rows: &[(u64, R)]) -> HnswIndex {
    let index = HnswIndex::new(rows[0].1.as_ref().len(), metric).expect("test: index");
    for batch in rows.chunks(100) {
        index.insert_batch_parallel(batch.iter().map(|(id, row)| (*id, row.as_ref())));
    }
    index
}

fn nearest(index: &HnswIndex, query: &[f32], k: usize, quality: SearchQuality) -> Vec<u64> {
    let found = index.search_with_quality(query, k, quality);
    let hits = found.expect("test: search");
    hits.iter().map(|hit| hit.id).collect()
}

/// Twenty rows, then two thousand of another group: a search in the middle
/// of the twenty answers with them, whatever the draw.
#[test]
fn a_group_inserted_before_a_larger_one_is_found() {
    for seed in 0..5 {
        let mut draw = StdRng::seed_from_u64(seed);
        let mut rows = square(&mut draw, 0, NEAR, 0.0);
        rows.extend(square(&mut draw, NEAR, FAR, 3.0));
        let index = built(DistanceMetric::Euclidean, &rows);

        let ids = nearest(&index, &[0.5, 0.5], 5, SearchQuality::Balanced);

        assert!(
            ids.len() == 5 && ids.iter().all(|&id| id < NEAR),
            "seed {seed}: {ids:?}"
        );
    }
}

/// A row of 128 coordinates, zero but for one half of them.
fn half_row(draw: &mut StdRng, second: bool) -> Vec<f32> {
    let mut row: Vec<f32> = (0..128).map(|_| 1.0 + draw.random::<f32>()).collect();
    let zeros = if second { 0..64 } else { 64..128 };
    row[zeros].fill(0.0);
    row
}

/// Twenty rows among two thousand that are fifty copies each of forty far
/// rows, in any order.
#[test]
fn rows_among_copies_of_far_rows_are_found() {
    let mut missed = Vec::new();
    for seed in 0..10 {
        let mut draw = StdRng::seed_from_u64(seed);
        let far: Vec<Vec<f32>> = (0..40).map(|_| half_row(&mut draw, true)).collect();
        let mut rows: Vec<Vec<f32>> = (0..50).flat_map(|_| far.clone()).collect();
        rows.extend((0..NEAR).map(|_| half_row(&mut draw, false)));
        for last in (1..rows.len()).rev() {
            rows.swap(last, draw.random_range(0..=last));
        }
        let rows: Vec<(u64, Vec<f32>)> = (0..).zip(rows).collect();
        let near = rows.iter().filter(|(_, row)| row[0] > 0.0);
        let near: Vec<u64> = near.map(|(id, _)| *id).collect();
        let index = built(DistanceMetric::Euclidean, &rows);

        let query = half_row(&mut draw, false);
        let ids = nearest(&index, &query, 5, SearchQuality::Balanced);

        if ids.len() < 5 || !ids.iter().all(|id| near.contains(id)) {
            missed.push(seed);
        }
    }
    assert!(missed.is_empty(), "missed by the draws {missed:?}");
}

/// Under an inner product, one row ten times longer than the others is the
/// neighbour of all: the others stay linked to each other.
#[test]
fn a_long_row_hides_no_other_from_an_inner_product_search() {
    let mut draw = StdRng::seed_from_u64(42);
    let mut row = || -> Vec<f32> { (0..32).map(|_| draw.random()).collect() };
    let mut rows: Vec<(u64, Vec<f32>)> = (0..FAR).map(|id| (id, row())).collect();
    rows[0].1.iter_mut().for_each(|x| *x *= 10.0);
    let index = built(DistanceMetric::DotProduct, &rows);

    let queries: Vec<Vec<f32>> = (0..50).map(|_| row()).collect();
    let found = found_of_exact(&index, &queries);

    assert!(found >= 490, "{found} of 500");
}

/// How many of the ten best rows of each query a search finds.
fn found_of_exact(index: &HnswIndex, queries: &[Vec<f32>]) -> usize {
    let found = |query: &Vec<f32>| {
        let exact = nearest(index, query, 10, SearchQuality::Perfect);
        let ids = nearest(index, query, 10, SearchQuality::Balanced);
        ids.iter().filter(|id| exact.contains(id)).count()
    };
    queries.iter().map(found).sum()
}

/// Under an inner product too, the rows of a group inserted after a larger one
/// are found, whatever the draw.
#[test]
fn a_far_group_is_found_by_an_inner_product_search() {
    for seed in 0..4 {
        let mut draw = StdRng::seed_from_u64(seed);
        let mut group = |centers: usize, from: usize, to: usize, count: usize| {
            let mut row = || -> Vec<f32> {
                let mut row = vec![0.0; 32];
                row[from..to].fill_with(|| draw.random::<f32>() - 0.5);
                row
            };
            let centers: Vec<Vec<f32>> = (0..centers).map(|_| row()).collect();
            let near = |i: usize| {
                let noise = row();
                let center = &centers[i % centers.len()];
                center.iter().zip(noise).map(|(x, y)| x + 0.3 * y).collect()
            };
            (0..count).map(near).collect::<Vec<Vec<f32>>>()
        };
        let first = group(20, 0, 16, 4_000);
        let far = group(20, 16, 32, 1_050);
        let (queries, far) = far.split_at(50);
        let rows: Vec<(u64, &[f32])> = (0..)
            .zip(first.iter().chain(far).map(Vec::as_slice))
            .collect();
        let index = built(DistanceMetric::DotProduct, &rows);

        let found = found_of_exact(&index, queries);

        assert!(found >= 475, "seed {seed}: {found} of 500");
    }
}
