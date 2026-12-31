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

/// Whatever the widths of the dimensions, the true distance is within the doubt of the
/// one by the codes, and no row scores better than its distance allows.
#[test]
fn a_row_is_never_better_than_its_code_allows() {
    let mut draw = StdRng::seed_from_u64(5);
    let widths: Vec<f32> = (0..70).map(|d| [0.001, 0.1, 1.0, 1.0][d % 4]).collect();
    let mut row = || -> Vec<f32> { widths.iter().map(|w| w * draw.random::<f32>()).collect() };
    let rows: Vec<Vec<f32>> = (0..400).map(|_| row()).collect();
    let units: Vec<Vec<f32>> = rows.iter().map(|row| unit_length(row)).collect();
    for (metric, rows) in [
        (DistanceMetric::Euclidean, rows),
        (DistanceMetric::Cosine, units),
    ] {
        let steps: Vec<f32> = widths.iter().map(|width| width / 255.0).collect();
        let quantizer = by_steps(&steps);
        for asked in &rows[..20] {
            let query = query(&quantizer, asked);
            for row in &rows {
                let codes = quantizer.quantize(row).data;
                assert!(Units::of(&quantizer).stand_for(&quantizer, &codes, row));
                let by_codes = query.to_codes(&codes);
                #[allow(clippy::cast_precision_loss)]
                let measured = (by_codes as f64).sqrt() * query.unit;
                assert!((measured - distance(asked, row)).abs() <= query.doubt);
                let best = query.best_score(metric, by_codes).expect("test: a bound");
                let order = rank_scores(best, score(metric, asked, row), metric.higher_is_better());
                assert!(order.is_le(), "{metric:?}: {best} at {measured}");
            }
        }
    }
}

/// A row half a step from its code in every dimension, on the side of the query: the
/// bound leaves no less than that.
#[test]
fn the_bound_holds_for_the_row_farthest_from_its_code() {
    let quantizer = by_steps(&[1.0; 64]);
    let (asked, row) = ([200.0; 64], [100.49; 64]);
    let query = query(&quantizer, &asked);
    let by_codes = query.to_codes(&quantizer.quantize(&row).data);
    let best = query.best_score(DistanceMetric::Euclidean, by_codes);
    let best = f64::from(best.expect("test: a bound"));
    let apart = distance(&asked, &row);
    assert!(best <= apart && best > apart - 2.0, "{best} for {apart}");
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

/// Rows nearer than the codes are off are not told from nearer ones.
#[test]
fn the_codes_do_not_measure_a_distance_under_their_doubt() {
    let quantizer = by_steps(&[0.01; 4]);
    let query = query(&quantizer, &[0.5; 4]);
    #[allow(clippy::cast_possible_truncation)]
    let doubt = query.doubt as f32;
    assert!((0.01..0.012).contains(&doubt), "{doubt}");
    for (metric, at) in [
        (DistanceMetric::Euclidean, (|apart| apart) as fn(f32) -> f32),
        (DistanceMetric::Cosine, |apart| 1.0 - apart * apart / 2.0),
    ] {
        assert!(!query.measures(metric, at(0.9 * doubt)), "{metric:?}");
        assert!(query.measures(metric, at(1.1 * doubt)), "{metric:?}");
    }
}
