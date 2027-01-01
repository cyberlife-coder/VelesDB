//! The range of values the codes of an `sq8` quantizer cover, in each dimension.
//!
//! The narrower a range, the finer its codes. It is taken on the middle of the
//! values, so that a few rows far from all the others do not widen it: those keep
//! their vector ([`QuantizedVectorStore`](super::quantization::QuantizedVectorStore)).

use super::quantization::ScalarQuantizer;
use super::sq8_units::Units;
use crate::error::{Error, Result};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

/// How far a range reaches past the middle half of the values, on each side, in
/// widths of that half: four standard deviations from the mean for a normal law.
const REACH: f64 = 2.5;

/// A range goes past the least and the greatest value by this part of the space
/// between them, for the rows to come.
const SPARE: f64 = 0.125;

/// How many times the reach is doubled, at most, for the codes to stand for half of
/// the rows.
const DOUBLINGS: usize = 20;

/// How many times the tolerance it could have makes a quantizer too coarse.
const COARSE: f32 = 1.5;

/// The least step: its inverse is finite.
const LEAST_STEP: f64 = 1e-37;

/// How the values of a dimension are spread.
struct Spread {
    /// What the middle half of the values is between.
    middle: (f64, f64),
    /// The least and the greatest.
    ends: (f64, f64),
}

impl Spread {
    /// `values` holds one at least.
    fn of(mut values: Vec<f32>) -> Self {
        values.sort_unstable_by(f32::total_cmp);
        let ends = (values[0].into(), values[values.len() - 1].into());
        let middle = middle_half(&values);
        if middle.0 < middle.1 {
            return Self { middle, ends };
        }
        // Mostly one value, 0 in a sparse row: the others say how wide it varies.
        values.retain(|&value| (f64::from(value) - middle.0).abs() > 0.0);
        let others = middle_half(&values);
        Self {
            middle: (middle.0.min(others.0), middle.1.max(others.1)),
            ends,
        }
    }

    /// The range of the codes when it reaches `reach` widths past the middle.
    fn range(&self, reach: f64) -> (f64, f64) {
        let (reach, spare) = (
            reach * (self.middle.1 - self.middle.0),
            SPARE * (self.ends.1 - self.ends.0),
        );
        let low = (self.middle.0 - reach).max(self.ends.0 - spare);
        let high = (self.middle.1 + reach).min(self.ends.1 + spare);
        (low.max(f32::MIN.into()), high.min(f32::MAX.into()))
    }
}

/// What the middle half of `values`, sorted, is between. Of none, nothing: a range
/// any other widens.
fn middle_half(values: &[f32]) -> (f64, f64) {
    match values.len().checked_sub(1) {
        Some(last) => {
            let quarter = values.len() / 4;
            (values[quarter].into(), values[last - quarter].into())
        }
        None => (f64::INFINITY, f64::NEG_INFINITY),
    }
}

/// A quantizer for rows like `rows`: its codes stand for half of them at least.
///
/// # Errors
///
/// Returns [`Error::InvalidQuantizerConfig`] if there is no row, if they differ in
/// dimension, or if a value is not finite.
pub(super) fn trained_on(rows: &[&[f32]]) -> Result<ScalarQuantizer> {
    let spreads = spreads_of(rows)?;
    let mut reach = REACH;
    let mut quantizer = over(&spreads, reach);
    for _ in 0..DOUBLINGS {
        if 2 * rows_apart(&quantizer, rows) <= rows.len() {
            break;
        }
        reach *= 2.0;
        quantizer = over(&spreads, reach);
    }
    Ok(quantizer)
}

/// A quantizer trained on `rows`, if `quantizer` no longer suits them: its steps are
/// too large for them, or it leaves more of them without a code than it needs to.
///
/// # Errors
///
/// As [`trained_on`].
pub(super) fn retrained_on(
    rows: &[&[f32]],
    quantizer: &ScalarQuantizer,
) -> Result<Option<ScalarQuantizer>> {
    let new = trained_on(rows)?;
    let is_coarse = Units::of(quantizer).tolerance() > COARSE * Units::of(&new).tolerance();
    let is_left = || rows_apart(quantizer, rows) > rows_apart(&new, rows) + rows.len() / 8;
    Ok((is_coarse || is_left()).then_some(new))
}

/// How many of `rows` the codes of `quantizer` do not stand for.
fn rows_apart(quantizer: &ScalarQuantizer, rows: &[&[f32]]) -> usize {
    let units = Units::of(quantizer);
    let is_apart = |row: &&&[f32]| !units.stand_for(quantizer, &quantizer.quantize(row).data, row);
    rows.iter().filter(is_apart).count()
}

fn spreads_of(rows: &[&[f32]]) -> Result<Vec<Spread>> {
    let refused = |why: &str| Err(Error::InvalidQuantizerConfig(why.to_string()));
    let Some(first) = rows.first() else {
        return refused("cannot train on empty vectors");
    };
    if rows.iter().any(|row| row.len() != first.len()) {
        return refused("all vectors must have same dimension");
    }
    if rows
        .iter()
        .any(|row| row.iter().any(|value| !value.is_finite()))
    {
        return refused("cannot train on a value that is not finite");
    }
    let values = |d: usize| rows.iter().map(|row| row[d]).collect();
    Ok((0..first.len()).map(|d| Spread::of(values(d))).collect())
}

/// The quantizer whose ranges reach `reach` widths past the middle of each spread.
///
/// Each range starts a part of a step lower, another in each dimension. Where many
/// dimensions hold the same few values, 0 and 1 for some, the codes would otherwise
/// round all of them by as much, and the differences would add up over the dimensions
/// instead of cancelling.
fn over(spreads: &[Spread], reach: f64) -> ScalarQuantizer {
    let mut min_vals = Vec::with_capacity(spreads.len());
    let mut scales = Vec::with_capacity(spreads.len());
    #[allow(clippy::cast_possible_truncation)] // rounded, within the range of `f32`
    for (spread, part) in spreads.iter().zip(parts_of_a_step(spreads.len())) {
        let (low, high) = spread.range(reach);
        let step = (high - low) / 255.0;
        min_vals.push((low - part * step).max(f32::MIN.into()) as f32);
        scales.push(step.max(LEAST_STEP).recip() as f32);
    }
    ScalarQuantizer::of_scales(min_vals, scales)
}

/// `count` parts of 1 at equal distances, in no order.
fn parts_of_a_step(count: usize) -> Vec<f64> {
    #[allow(clippy::cast_precision_loss)]
    let mut parts: Vec<f64> = (0..count).map(|i| i as f64 / count as f64).collect();
    parts.shuffle(&mut StdRng::seed_from_u64(0));
    parts
}

#[cfg(test)]
#[path = "sq8_training_tests.rs"]
mod tests;
