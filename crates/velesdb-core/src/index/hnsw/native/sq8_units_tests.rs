//! A distance by the codes is never farther from the true one than it says.

use super::super::quantization::ScalarQuantizer;
use super::{Sq8Query, Units};
use crate::distance::{rank_scores, DistanceMetric};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

/// A quantizer whose codes start at 0 and go by `steps`.
fn by_steps(steps: &[f32]) -> ScalarQuantizer {
    let scales = steps.iter().map(|step| 1.0 / step).collect();
    ScalarQuantizer::of_scales(vec![0.0; steps.len()], scales)
}

fn query(quantizer: &ScalarQuantizer, query: &[f32]) -> Sq8Query {
    let query = Units::of(quantizer).query(quantizer, query);
    query.expect("test: near the range")
}

fn distance(a: &[f32], b: &[f32]) -> f64 {
    let squares = a.iter().zip(b).map(|(a, b)| f64::from(a - b).powi(2));
    squares.sum::<f64>().sqrt()
}

fn unit_length(row: &[f32]) -> Vec<f32> {
    let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
    row.iter().map(|x| x / norm).collect()
}

/// The score `metric` gives two rows, of unit length under Cosine.
#[allow(clippy::cast_possible_truncation)]
fn score(metric: DistanceMetric, a: &[f32], b: &[f32]) -> f32 {
    let apart = distance(a, b);
    match metric {
        DistanceMetric::Cosine => (1.0 - apart * apart / 2.0) as f32,
        _ => apart as f32,
    }
}

/// 400 rows of 70 dimensions, a part of them narrow, and the quantizer of their range.
fn rows_of_many_widths() -> (ScalarQuantizer, Vec<Vec<f32>>) {
    let mut draw = StdRng::seed_from_u64(5);
    let widths: Vec<f32> = (0..70).map(|d| [0.001, 0.1, 1.0, 1.0][d % 4]).collect();
    let mut row = || -> Vec<f32> { widths.iter().map(|w| w * draw.random::<f32>()).collect() };
    let rows = (0..400).map(|_| row()).collect();
    let steps: Vec<f32> = widths.iter().map(|width| width / 255.0).collect();
    (by_steps(&steps), rows)
}

/// A distance by the codes is off by what stands apart at most, and hardly a row scores
/// better than its distance allows: one in a thousand, not none, or the bound would be
/// wider than it says.
#[test]
fn hardly_a_row_is_better_than_its_code_allows() {
    let (quantizer, rows) = rows_of_many_widths();
    let units: Vec<Vec<f32>> = rows.iter().map(|row| unit_length(row)).collect();
    for (metric, rows) in [
        (DistanceMetric::Euclidean, rows),
        (DistanceMetric::Cosine, units),
    ] {
        let mut better = 0;
        for asked in &rows[..100] {
            let query = query(&quantizer, asked);
            for row in &rows {
                let codes = quantizer.quantize(row).data;
                assert!(Units::of(&quantizer).stand_for(&quantizer, &codes, row));
                let by_codes = query.to_codes(&codes);
                #[allow(clippy::cast_precision_loss)]
                let measured = (by_codes as f64).sqrt() * query.unit;
                assert!((measured - distance(asked, row)).abs() <= query.apart);
                let best = query.best_score(metric, by_codes).expect("test: a bound");
                let order = rank_scores(best, score(metric, asked, row), metric.higher_is_better());
                better += usize::from(order.is_gt());
            }
        }
        assert!(
            (4..=100).contains(&better),
            "{metric:?}: {better} of 40,000"
        );
    }
}

/// Rows that hold the same two values in every dimension: the codes round them by as much
/// in all, were it not for the part of a step each range starts lower. Those better than
/// the bound are often beside the same query: several sets of rows are counted together.
#[test]
fn hardly_a_row_of_two_values_is_better_than_its_code_allows() {
    let mut draw = StdRng::seed_from_u64(8);
    let mut row = || -> Vec<f32> {
        let bit = |_| f32::from(u8::from(draw.random::<bool>()));
        (0..256).map(bit).collect()
    };
    let sets: Vec<Vec<Vec<f32>>> = (0..8).map(|_| (0..100).map(|_| row()).collect()).collect();
    for metric in [DistanceMetric::Euclidean, DistanceMetric::Cosine] {
        let mut better = 0;
        for rows in &sets {
            let rows: Vec<Vec<f32>> = match metric {
                DistanceMetric::Cosine => rows.iter().map(|row| unit_length(row)).collect(),
                _ => rows.clone(),
            };
            let sample: Vec<&[f32]> = rows.iter().map(Vec::as_slice).collect();
            let quantizer = ScalarQuantizer::train(&sample).expect("test: trained");
            for asked in &rows[..50] {
                let query = query(&quantizer, asked);
                for row in &rows {
                    let by_codes = query.to_codes(&quantizer.quantize(row).data);
                    let best = query.best_score(metric, by_codes).expect("test: a bound");
                    let found = score(metric, asked, row);
                    let order = rank_scores(best, found, metric.higher_is_better());
                    better += usize::from(order.is_gt());
                }
            }
        }
        assert!(better <= 100, "{metric:?}: {better} of 40,000");
    }
}

/// Rows a few steps from the query, where what the codes round off across the line is
/// most of the distance: the bound stays below the true distance.
#[test]
fn hardly_a_near_row_is_better_than_its_code_allows() {
    let (quantizer, rows) = rows_of_many_widths();
    let mut draw = StdRng::seed_from_u64(6);
    let (mut better, mut sum) = (0, 0.0);
    for row in &rows {
        let asked: Vec<f32> = (row.iter().enumerate())
            .map(|(d, x)| x + [0.0, 0.0, 0.01, 0.01][d % 4] * draw.random_range(-1.0..1.0))
            .collect();
        let query = query(&quantizer, &asked);
        let by_codes = query.to_codes(&quantizer.quantize(row).data);
        let best = query.best_score(DistanceMetric::Euclidean, by_codes);
        let best = f64::from(best.expect("test: a bound"));
        better += usize::from(best > distance(&asked, row));
        sum += best / distance(&asked, row);
    }
    assert!(better <= 2, "{better} of 400");
    let share = sum / 400.0;
    assert!((0.5..0.95).contains(&share), "{share} of the distance");
}

/// Rows within the range are all nearer to their codes than the tolerance, which is not
/// much more than what they are apart: over many dimensions, half again at most.
#[test]
fn the_tolerance_is_a_little_more_than_what_rows_are_apart() {
    let mut draw = StdRng::seed_from_u64(9);
    for (dimension, most) in [(1, 1e6), (2, 1e6), (64, 1.5), (1_024, 1.15)] {
        let mut row = || -> Vec<f32> { (0..dimension).map(|_| draw.random()).collect() };
        let rows: Vec<Vec<f32>> = (0..500).map(|_| row()).collect();
        let sample: Vec<&[f32]> = rows.iter().map(Vec::as_slice).collect();
        let quantizer = ScalarQuantizer::train(&sample).expect("test: trained");
        let units = Units::of(&quantizer);
        let farthest = (rows.iter().map(|row| {
            let codes = quantizer.quantize(row).data;
            assert!(units.stand_for(&quantizer, &codes, row), "{dimension}");
            distance(row, &quantizer.dequantize(&quantizer.quantize(row)))
        }))
        .fold(0.0, f64::max);
        let tolerance = f64::from(units.tolerance());
        assert!(
            tolerance <= most * farthest,
            "{dimension}: {tolerance} for {farthest}"
        );
    }
}

/// With few dimensions the roundings do not cancel: the bound is what a row and its code
/// can be apart.
#[test]
fn the_bound_in_one_dimension_is_half_a_step() {
    let quantizer = by_steps(&[1.0]);
    let query = query(&quantizer, &[200.0]);
    let by_codes = query.to_codes(&quantizer.quantize(&[100.49]).data);
    let best = query.best_score(DistanceMetric::Euclidean, by_codes);
    let best = f64::from(best.expect("test: a bound"));
    assert!((99.3..=99.51).contains(&best), "{best} for 99.51");
}

/// What the query loses in units counts: rows half a unit from the query by every one of
/// 64 dimensions are not farther than they are.
#[test]
fn the_bound_counts_what_the_query_is_rounded_by() {
    let quantizer = by_steps(&[1.0; 64]);
    let units = Units::of(&quantizer);
    let asked = |past: f64| {
        #[allow(clippy::cast_possible_truncation)]
        let past = (past * units.unit) as f32;
        let at = |(min, _, middle): (f32, u16, f32)| min + middle + past;
        let asked: Vec<f32> = units.dimensions(&quantizer).map(at).collect();
        query(&quantizer, &asked)
    };
    let lost = asked(0.5).apart - asked(0.0).apart;
    assert!((lost - 4.0 * units.unit).abs() < 0.1 * units.unit, "{lost}");
}

/// Metrics that do not rank as L2 does have no bound.
#[test]
fn another_metric_has_no_bound() {
    let quantizer = by_steps(&[1.0; 4]);
    let query = query(&quantizer, &[1.0; 4]);
    assert_eq!(query.best_score(DistanceMetric::DotProduct, 9), None);
}

/// A row with one value past the range is known by its vector, whose distance is the
/// true one.
#[test]
fn a_row_with_one_value_past_the_range_is_apart_from_its_codes() {
    let quantizer = by_steps(&[1.0; 16]);
    let units = Units::of(&quantizer);
    let stands = |last: f32| {
        let mut row = [100.0; 16];
        row[15] = last;
        units.stand_for(&quantizer, &quantizer.quantize(&row).data, &row)
    };
    assert!(stands(255.0) && stands(256.5));
    assert!(!stands(258.0) && !stands(-3.0) && !stands(1e30));

    let query = query(&quantizer, &[100.0; 16]);
    let mut row = [100.0; 16];
    row[15] = 400.0;
    #[allow(clippy::cast_precision_loss)]
    let apart = (query.to_row(&row) as f64).sqrt() * query.unit;
    assert!((apart - 300.0).abs() < 0.1, "{apart}");
}

/// Dimensions too narrow for their codes to have a weight do not make a row known by its
/// vector, however many, wherever its values are in them.
#[test]
fn rows_are_known_by_their_codes_beside_many_dimensions_without_weight() {
    let narrow = 1.0 / 9_000.0;
    let mut steps = vec![narrow; 4_097];
    steps[0] = 1.0;
    let quantizer = by_steps(&steps);
    let units = Units::of(&quantizer);
    for end in [0.0, 255.0 * narrow] {
        let mut row = vec![end; 4_097];
        row[0] = 100.0;
        let codes = quantizer.quantize(&row).data;
        assert!(units.stand_for(&quantizer, &codes, &row), "{end}");
    }
}

/// A query is compared with the codes up to nearly twice their range away, and past
/// that by the vectors.
#[test]
fn a_query_far_from_the_range_is_not_compared_with_the_codes() {
    let quantizer = by_steps(&[1.0; 8]);
    let asked = |first: f32| {
        let mut asked = [100.0; 8];
        asked[0] = first;
        Units::of(&quantizer).query(&quantizer, &asked)
    };
    assert!(asked(700.0).is_some() && asked(-460.0).is_some());
    assert!(asked(730.0).is_none() && asked(-480.0).is_none());
    assert!(asked(f32::MAX).is_none());
}

/// A dimension that hardly varies tells no row of codes from another: the query is as
/// far from all of them there, however far.
#[test]
fn a_dimension_without_weight_adds_the_same_to_every_row() {
    let quantizer = by_steps(&[1.0, 1e-9]);
    let query = query(&quantizer, &[10.0, 5_000.0]);
    for code in [0, 255] {
        #[allow(clippy::cast_precision_loss)]
        let apart = (query.to_codes(&[10, code]) as f64).sqrt() * query.unit;
        assert!((apart - 5_000.0).abs() < 1.0, "{apart}");
    }
}
