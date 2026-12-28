//! Tests for the `RaBitQ` estimate.

use super::*;

/// A unit vector of `dim` coordinates, another for each `seed`.
fn direction(dim: u16, seed: f32) -> Vec<f32> {
    unit(
        (0..dim)
            .map(f32::from)
            .map(|i| (seed + i * 1.37).sin() + (seed * 0.7 + i * 0.31).cos()),
    )
}

fn unit(values: impl Iterator<Item = f32>) -> Vec<f32> {
    let raw: Vec<f32> = values.collect();
    let norm = dot(&raw, &raw).sqrt();
    raw.into_iter().map(|x| x / norm).collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn signs(row: &[f32]) -> Vec<f32> {
    row.iter()
        .map(|v| if *v >= 0.0 { 1.0 } else { -1.0 })
        .collect()
}

fn bits_of(row: &[f32]) -> Vec<u64> {
    let mut bits = vec![0u64; row.len().div_ceil(64)];
    for (i, value) in row.iter().enumerate() {
        bits[i / 64] |= u64::from(*value >= 0.0) << (i % 64);
    }
    bits
}

/// The code of a unit `row`, whose coordinates are taken as rotated.
fn correction_of(row: &[f32]) -> RaBitQCorrection {
    let root = dot(&signs(row), &signs(row)).sqrt();
    RaBitQCorrection {
        vector_norm: 1.0,
        quantization_ip: dot(row, &signs(row)) / root,
    }
}

/// The mean error of the distance estimated between unit vectors `angle` apart.
fn mean_error(dim: u16, angle: f32) -> f32 {
    let errors = (0..40u8).map(|seed| {
        let query = direction(dim, f32::from(seed));
        let aside = direction(dim, f32::from(seed) + 100.0);
        let along = dot(&aside, &query);
        let aside = unit(aside.iter().zip(&query).map(|(a, q)| a - along * q));
        let row = unit(
            query
                .iter()
                .zip(&aside)
                .map(|(q, a)| angle.cos() * q + angle.sin() * a),
        );
        let exact = 2.0 * (angle / 2.0).sin();
        let prepared = PreparedQuery::new(1.0, &query);
        (prepared.distance(&bits_of(&row), correction_of(&row)) - exact).abs()
    });
    errors.sum::<f32>() / 40.0
}

/// The sum read from the bits is that of the query's coordinates under the
/// signs of the code, each off by a step at most.
#[test]
#[allow(clippy::cast_precision_loss)]
fn the_sum_follows_the_query_within_a_step_a_coordinate() {
    for dim in [1u16, 63, 64, 65, 128, 300] {
        let (query, row) = (direction(dim, 0.3), direction(dim, 2.1));
        let exact = dot(&query, &signs(&row));
        let largest = query.iter().fold(0.0f32, |max, v| max.max(v.abs()));
        let step = largest / f32::from(TOP_LEVEL);
        let (_, sum) = PreparedQuery::new(1.0, &query).compare(&bits_of(&row));
        let error = (sum as f32 * step - exact).abs();
        assert!(error <= step * f32::from(dim) * 1.001, "{dim}: {error}");
        if dim >= 128 {
            assert!(error < 0.05 * f32::from(dim).sqrt(), "{dim}: {error}");
        }
    }
}

/// Every level counts for its value, from one end to the other.
#[test]
#[allow(clippy::cast_precision_loss)]
fn every_level_counts_for_its_value() {
    let query: Vec<f32> = (0..16u8).map(|l| f32::from(2 * l) - 15.0).collect();
    let total: f32 = query.iter().sum();
    let prepared = PreparedQuery::new(1.0, &query);
    for (at, value) in query.iter().enumerate() {
        // Every sign is negative but one.
        let (_, sum) = prepared.compare(&[1 << at]);
        assert!(
            (sum as f32 - (2.0 * value - total)).abs() < 1e-3,
            "{at}: {sum}"
        );
    }
}

/// The signs counted are those of the query's coordinates.
#[test]
fn the_signs_that_differ_are_counted() {
    let query = direction(300, 0.3);
    let prepared = PreparedQuery::new(1.0, &query);
    assert_eq!(prepared.compare(&bits_of(&query)).0, 0);
    let opposite: Vec<f32> = query.iter().map(|v| -v).collect();
    assert_eq!(prepared.compare(&bits_of(&opposite)).0, 300);
    let row = direction(300, 2.1);
    let apart = signs(&query)
        .iter()
        .zip(signs(&row))
        .filter(|(q, r)| **q * r < 0.0)
        .count();
    assert_eq!(prepared.compare(&bits_of(&row)).0, apart);
}

/// Rows that almost coincide are read from the signs alone, whose error falls
/// with the angle; rows far apart from the product alone, twice as close as the
/// signs would be.
#[test]
fn the_error_falls_with_the_angle() {
    let errors = [0.02, 0.1, 0.4, 1.2].map(|angle| mean_error(256, angle));
    let most = [0.02, 0.03, 0.05, 0.06];
    for (error, most) in errors.iter().zip(most) {
        assert!(*error < most, "{errors:?}");
    }
}

/// A row past every close angle, or a code of no meaning, is still ranked.
#[test]
fn the_parts_go_from_one_to_none() {
    let table = BySigns::table(1.0, 256.0);
    assert!((table[0].part - 1.0).abs() < f32::EPSILON);
    assert!((table[8].part - 1.0).abs() < f32::EPSILON, "under CLOSE");
    assert!(table[9].part < 1.0);
    assert!(table.windows(2).all(|w| w[1].part <= w[0].part));
    assert_eq!(table.len(), 45, "the last is the last under APART");
}

/// Bits past the dimension, which no encoder writes, cannot push a sum out of
/// its bounds.
#[test]
fn bits_past_the_dimension_leave_the_sum_within_its_bounds() {
    let prepared = PreparedQuery::new(1.0, &direction(70, 0.3));
    let bound = i64::from(TOP_LEVEL) * 70;
    for word in [0, u64::MAX] {
        let (signs, sum) = prepared.compare(&[word, u64::MAX]);
        assert!(signs <= 70 && (-bound..=bound).contains(&sum), "{sum}");
    }
}
