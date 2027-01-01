//! The ranges a training gives, on the shapes of rows that make them hard to choose.

use super::super::quantization::ScalarQuantizer;
use super::super::sq8_units::Units;
use super::{retrained_on, rows_apart, trained_on};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

/// `count` rows of independent values within `width` of 0, in 16 dimensions.
fn even(count: usize, width: f32) -> Vec<Vec<f32>> {
    let mut draw = StdRng::seed_from_u64(1);
    let mut value = || width * (2.0 * draw.random::<f32>() - 1.0);
    (0..count)
        .map(|_| (0..16).map(|_| value()).collect())
        .collect()
}

fn slices(rows: &[Vec<f32>]) -> Vec<&[f32]> {
    rows.iter().map(Vec::as_slice).collect()
}

fn trained(rows: &[Vec<f32>]) -> ScalarQuantizer {
    trained_on(&slices(rows)).expect("test: trained")
}

/// The width of the range of dimension `d`.
fn width(quantizer: &ScalarQuantizer, d: usize) -> f32 {
    255.0 * quantizer.inv_scales[d]
}

/// The range holds every value of even rows and an eighth more on each side, for those
/// to come.
#[test]
fn the_range_of_even_rows_goes_a_little_past_them() {
    let rows = even(1_000, 1.0);
    let quantizer = trained(&rows);
    for d in 0..16 {
        assert!((2.45..=2.5).contains(&width(&quantizer, d)), "{d}");
        assert!((-1.25..=-1.2).contains(&quantizer.min_vals[d]), "{d}");
    }
    assert_eq!(rows_apart(&quantizer, &slices(&rows)), 0);
}

/// Rows far out in one dimension do not widen its range, up to a fifth of them.
#[test]
fn far_values_do_not_widen_a_range() {
    for one_in in [200, 50, 5] {
        let mut rows = even(1_000, 1.0);
        for row in rows.iter_mut().step_by(one_in) {
            row[3] = 10_000.0;
        }
        let quantizer = trained(&rows);
        assert!(width(&quantizer, 3) < 20.0, "one in {one_in}");
        let far = rows.len().div_ceil(one_in);
        assert_eq!(rows_apart(&quantizer, &slices(&rows)), far);
    }
}

/// Values without a common width, as those of a Cauchy law: the range reaches further
/// until its codes stand for half of the rows.
#[test]
fn a_range_reaches_half_of_the_rows() {
    let mut rows = even(1_000, 1.0);
    for value in rows.iter_mut().flatten() {
        *value = (*value * std::f32::consts::FRAC_PI_2).tan();
    }
    let apart = rows_apart(&trained(&rows), &slices(&rows));
    assert!((100..=500).contains(&apart), "{apart} rows");
}

/// A dimension that is mostly 0 has the range of its other values.
#[test]
fn a_sparse_dimension_has_the_range_of_its_other_values() {
    let mut rows = vec![vec![0.0; 2]; 1_000];
    for (at, row) in (0_u8..100).zip(rows.iter_mut().step_by(10)) {
        row[1] = 1.0 + f32::from(at) / 100.0;
    }
    let quantizer = trained(&rows);
    assert!((2.0..=2.5).contains(&width(&quantizer, 1)));
    // In so few dimensions, the two roundings of a value may both be at their worst.
    assert!(rows_apart(&quantizer, &slices(&rows)) < 10);
}

/// One dimension some thousands of times wider than the others, a price beside an
/// embedding: the codes have no weight in these, and stand for the rows all the same.
#[test]
fn a_very_wide_dimension_leaves_the_rows_their_codes() {
    for wide in [1_000.0, 10_000.0, 1e6] {
        let mut draw = StdRng::seed_from_u64(2);
        let mut row = || -> Vec<f32> { (0..1_536).map(|_| draw.random()).collect() };
        let mut rows: Vec<Vec<f32>> = (0..300).map(|_| row()).collect();
        for row in &mut rows {
            row[9] *= wide;
        }
        let apart = rows_apart(&trained(&rows), &slices(&rows));
        // But by exception: a value may be rounded at its worst twice.
        assert!(apart < 10, "{wide} times as wide: {apart} of 300");
    }
}

/// Values at the ends of what an `f32` holds, all alike or a hair apart: the scales are
/// finite and positive, or the quantizer could be saved and not read back.
#[test]
fn every_scale_is_finite_and_positive() {
    let ends = vec![
        vec![f32::MIN, 1.0, f32::MIN_POSITIVE, 1.0],
        vec![f32::MAX, 1.0, 0.0, 1.0 + f32::EPSILON],
    ];
    let quantizer = trained(&ends);
    let numbers = quantizer.min_vals.iter().chain(&quantizer.scales);
    let mut numbers = numbers.chain(&quantizer.inv_scales);
    assert!(numbers.all(|number| number.is_finite()), "{quantizer:?}");
    let mut scales = quantizer.scales.iter().chain(&quantizer.inv_scales);
    assert!(scales.all(|scale| *scale > 0.0), "{quantizer:?}");
}

#[test]
fn rows_no_range_can_be_taken_from_are_refused() {
    for (rows, why) in [
        (vec![], "empty vectors"),
        (vec![vec![0.0], vec![0.0; 2]], "same dimension"),
        (vec![vec![0.0], vec![f32::NAN]], "not finite"),
        (vec![vec![f32::INFINITY]], "not finite"),
    ] {
        let error = trained_on(&slices(&rows)).expect_err("test: refused");
        assert!(error.to_string().contains(why), "{error}");
    }
}

fn is_replaced(quantizer: &ScalarQuantizer, rows: &[Vec<f32>]) -> bool {
    let new = retrained_on(&slices(rows), quantizer).expect("test: trained");
    new.is_some()
}

/// A quantizer is kept while its steps are up to half as large again as they could be,
/// and while it leaves no more than an eighth of the rows without a code.
#[test]
fn a_quantizer_is_replaced_when_it_no_longer_suits_the_rows() {
    let rows = even(1_000, 1.0);
    for (width, replaced) in [(1.0, false), (1.4, false), (1.6, true), (50.0, true)] {
        let quantizer = trained(&even(1_000, width));
        assert_eq!(is_replaced(&quantizer, &rows), replaced, "{width}");
    }
    let quantizer = trained(&rows);
    for (moved, replaced) in [(100, false), (120, false), (130, true), (1_000, true)] {
        let mut rows = rows.clone();
        rows[..moved].iter_mut().for_each(|row| row[7] += 2.3);
        assert_eq!(is_replaced(&quantizer, &rows), replaced, "{moved} rows");
    }
}

/// The quantizer that replaces another suits the rows better than it did.
#[test]
fn the_new_quantizer_suits_the_rows() {
    let rows = even(1_000, 1.0);
    let coarse = trained(&even(1_000, 50.0));
    let new = retrained_on(&slices(&rows), &coarse).expect("test: trained");
    let new = new.expect("test: replaced");
    assert!(Units::of(&new).tolerance() * 40.0 < Units::of(&coarse).tolerance());
}
