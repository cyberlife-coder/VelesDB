//! Tests for `RaBitQVectorStore`.

use super::RaBitQVectorStore;
use crate::distance::DistanceMetric;
use crate::quantization::RaBitQIndex;

const DIM: u16 = 70;

/// Vectors of uneven length around a centroid that is not the origin.
fn rows() -> Vec<Vec<f32>> {
    (0..200u16)
        .map(|row| {
            (0..DIM)
                .map(|i| {
                    let phase = f32::from(row) * 0.37 + f32::from(i) * 1.13;
                    (1.5 + phase.sin()) * (0.5 + f32::from(row % 7))
                })
                .collect()
        })
        .collect()
}

fn filled(metric: DistanceMetric) -> (RaBitQIndex, RaBitQVectorStore) {
    let index = RaBitQIndex::train(&rows(), 42).unwrap();
    let mut store = RaBitQVectorStore::new(metric, usize::from(DIM), 10);
    for row in rows() {
        store.push(&index, &row).unwrap();
    }
    (index, store)
}

/// The share of pairs of rows that the store puts in the order of `exact`.
fn agreement(metric: DistanceMetric, exact: impl Fn(&[f32], &[f32]) -> f32) -> f32 {
    let (index, store) = filled(metric);
    let query: Vec<f32> = (0..DIM).map(|i| 1.0 + (f32::from(i) * 0.9).cos()).collect();
    let prepared = index.prepare_query(&query).unwrap();
    let (rows, mut same, mut pairs) = (rows(), 0.0, 0.0);
    for a in 0..rows.len() {
        for b in 0..a {
            let estimated = store.rank(&prepared, a) < store.rank(&prepared, b);
            pairs += 1.0;
            same += f32::from(u8::from(
                estimated == (exact(&query, &rows[a]) < exact(&query, &rows[b])),
            ));
        }
    }
    same / pairs
}

fn squared_distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

fn less_inner_product(a: &[f32], b: &[f32]) -> f32 {
    -a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>()
}

#[test]
fn a_store_ranks_by_its_metric() {
    let by_product = agreement(DistanceMetric::DotProduct, less_inner_product);
    assert!(by_product > 0.9, "inner product: {by_product}");
    let by_distance = agreement(DistanceMetric::Euclidean, squared_distance);
    assert!(by_distance > 0.9, "distance: {by_distance}");
    let crossed = agreement(DistanceMetric::Euclidean, less_inner_product);
    assert!(crossed < 0.8, "the two orders must differ here: {crossed}");
}

#[test]
fn a_store_counts_its_rows() {
    let (_, store) = filled(DistanceMetric::Euclidean);
    assert_eq!(store.len(), 200);
    assert!(!store.is_empty());
    assert_eq!(store.dimension(), usize::from(DIM));
    assert!(RaBitQVectorStore::new(DistanceMetric::Euclidean, usize::from(DIM), 0).is_empty());
}

#[test]
fn a_store_keeps_the_code_of_each_row() {
    let (index, store) = filled(DistanceMetric::Euclidean);
    for (at, row) in rows().iter().enumerate() {
        let code = index.encode(row).unwrap();
        assert_eq!(store.get_bits_slice(at), Some(&code.bits[..]));
    }
}

#[test]
fn a_row_that_is_not_there_has_no_code_and_no_rank() {
    let (index, store) = filled(DistanceMetric::Euclidean);
    let prepared = index.prepare_query(&[1.0; DIM as usize]).unwrap();
    assert!(store.get_bits_slice(200).is_none());
    assert!(store.rank(&prepared, 200).is_none());
}

#[test]
fn a_row_of_another_dimension_leaves_the_store_as_it_was() {
    let (index, mut store) = filled(DistanceMetric::DotProduct);
    assert!(store.push(&index, &[1.0; 3]).is_err());
    assert_eq!(store.len(), 200);
    store.push(&index, &rows()[5]).unwrap();
    assert_eq!(store.get_bits_slice(200), store.get_bits_slice(5));
}

#[test]
fn prefetching_changes_nothing() {
    let (_, store) = filled(DistanceMetric::Euclidean);
    for at in 0..205 {
        store.prefetch(at);
    }
    assert_eq!(store.len(), 200);
}
