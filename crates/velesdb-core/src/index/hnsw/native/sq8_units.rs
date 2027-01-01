//! What the codes of an `sq8` quantizer stand for, in whole numbers.
//!
//! A step of the codes is worth more in a dimension that varies more. The distance
//! counts each step for what it is worth, in one unit common to all dimensions: a
//! sixteenth of the largest step.

use super::quantization::ScalarQuantizer;
use crate::simd_native::codes::{worth, WeighedQuery, MAX_WEIGHT, VALUES};
use crate::simd_native::squared_l2_native;
use crate::DistanceMetric;

/// A code times its weight is counted in this many parts of the unit.
const WEIGHT_ONE: f64 = 256.0;

/// The middle of a range, in steps of its codes.
const MIDDLE_CODE: f64 = 127.5;

/// How many standard deviations a distance by the codes is expected to be off at most:
/// one in a thousand or so is off by more.
const DEVIATIONS: f64 = 3.0;

/// The unit of a quantizer, and the weight of a step of each dimension.
#[derive(Debug, Clone)]
pub(super) struct Units {
    unit: f64,
    weights: Vec<u16>,
    /// The farthest from its code a row can be and be known by it.
    tolerance: f32,
    /// How far from its code a row is along one line, by exception at most.
    along: f64,
}

impl Units {
    pub(super) fn of(quantizer: &ScalarQuantizer) -> Self {
        let steps = || quantizer.inv_scales.iter().map(|&step| f64::from(step));
        let unit = steps().fold(0.0, f64::max) * WEIGHT_ONE / f64::from(MAX_WEIGHT);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to MAX_WEIGHT
        let weights: Vec<u16> = steps()
            .map(|step| (step / unit * WEIGHT_ONE).round() as u16)
            .collect();
        // Half a step in each dimension, and the half unit a worth is rounded by; half
        // the range where the codes have no weight. A row within the range of its codes
        // is nearer than that but by exception.
        let halves = |(step, &weight): (f64, &u16)| match weight {
            0 => (MIDDLE_CODE * step).powi(2),
            _ => (step * step + unit * unit) / 4.0,
        };
        let squares: f64 = steps().zip(&weights).map(halves).sum();
        #[allow(clippy::cast_possible_truncation)] // rounded
        let tolerance = squares.sqrt() as f32;
        // Along the line to a query, the roundings of the dimensions mostly cancel: what
        // is left deviates no more than that of the widest step, uniform over it. The
        // half units of the row and of the query add little to it.
        let widest = unit * f64::from(MAX_WEIGHT) / WEIGHT_ONE;
        let along = DEVIATIONS * ((widest * widest + 2.0 * unit * unit) / 12.0).sqrt();
        Self {
            unit,
            weights,
            tolerance,
            along,
        }
    }

    /// The farthest from its code a row can be and be known by it.
    pub(super) const fn tolerance(&self) -> f32 {
        self.tolerance
    }

    /// The least value of each dimension, the weight of its steps, and how far past its
    /// worth a code stands: half the unit it is rounded down to, or the middle of the
    /// range where the codes have no weight.
    fn dimensions<'a>(
        &'a self,
        quantizer: &'a ScalarQuantizer,
    ) -> impl Iterator<Item = (f32, u16, f32)> + 'a {
        #[allow(clippy::cast_possible_truncation)] // rounded
        let (half_unit, middle_code) = ((self.unit / 2.0) as f32, MIDDLE_CODE as f32);
        let steps = quantizer.inv_scales.iter().zip(&self.weights);
        (quantizer.min_vals.iter().zip(steps)).map(move |(&min, (&step, &weight))| {
            let middle = if weight == 0 {
                middle_code * step
            } else {
                half_unit
            };
            (min, weight, middle)
        })
    }

    /// Whether `codes` are nearer to `row` than the tolerance.
    pub(super) fn stand_for(&self, quantizer: &ScalarQuantizer, codes: &[u8], row: &[f32]) -> bool {
        #[allow(clippy::cast_possible_truncation)] // rounded
        let unit = self.unit as f32;
        let squares: f32 = (row.iter().zip(codes).zip(self.dimensions(quantizer)))
            .map(|((value, &code), (min, weight, middle))| {
                let apart = value - min - f32::from(worth(code, weight)) * unit - middle;
                apart * apart
            })
            .sum();
        squares <= self.tolerance * self.tolerance
    }

    /// `query` in units, or `None` when it is too far from the range of the codes to
    /// be counted in them.
    pub(super) fn query(&self, quantizer: &ScalarQuantizer, query: &[f32]) -> Option<Sq8Query> {
        let mut values = Vec::with_capacity(query.len());
        let (mut fixed, mut lost) = (0.0, 0.0);
        for (&value, (min, weight, middle)) in query.iter().zip(self.dimensions(quantizer)) {
            let at = (f64::from(value) - f64::from(min) - f64::from(middle)) / self.unit;
            // Codes without a weight are all worth 0: as far from every row.
            if weight == 0 {
                fixed += at * at;
                values.push(0);
                continue;
            }
            let rounded = at.round();
            values.push(whole_value(rounded)?);
            lost += (at - rounded) * (at - rounded);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // saturates
        Some(Sq8Query {
            codes: WeighedQuery::new(values.len(), |d| (values[d], self.weights[d])),
            fixed: fixed as u64,
            vector: query.to_vec(),
            unit: self.unit,
            apart: f64::from(self.tolerance) + lost.sqrt() * self.unit,
            along: self.along,
        })
    }
}

/// `value`, a whole number, if a query may have it.
fn whole_value(value: f64) -> Option<i16> {
    #[allow(clippy::cast_possible_truncation)] // a whole number under 2^15, checked here
    let (small, whole) = (value as f32, value as i16);
    VALUES.contains(&small).then_some(whole)
}

/// A query counted in the unit of the codes, and its own vector for the rows that
/// have none.
#[derive(Debug, Clone)]
pub struct Sq8Query {
    codes: WeighedQuery,
    /// The part of the distance that is the same for every row of codes.
    fixed: u64,
    vector: Vec<f32>,
    unit: f64,
    /// The farthest the query and a row can be from what stands for them, together.
    apart: f64,
    /// How far they are along the line from one to the other, by exception at most.
    along: f64,
}

impl Sq8Query {
    /// The squared distance to the row `codes` stand for, in squared units.
    #[inline]
    pub(super) fn to_codes(&self, codes: &[u8]) -> u64 {
        self.codes.squared_l2(codes).saturating_add(self.fixed)
    }

    /// The squared distance to `row`, in squared units.
    pub(super) fn to_row(&self, row: &[f32]) -> u64 {
        let squared = f64::from(squared_l2_native(&self.vector, row));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // saturates
        let units = (squared / (self.unit * self.unit)) as u64;
        units
    }

    /// The best score of a row at `distance`, or `None` for a metric that does not
    /// rank as L2 does. One row in a thousand or so scores better.
    pub(super) fn best_score(&self, metric: DistanceMetric, distance: u64) -> Option<f32> {
        #[allow(clippy::cast_precision_loss)]
        let measured = (distance as f64).sqrt() * self.unit;
        // What is off across the line only adds to the distance: as the other side of a
        // right angle.
        let across = (measured * measured - self.apart * self.apart)
            .max(0.0)
            .sqrt();
        let nearest = (measured - self.apart).max(across - self.along).max(0.0);
        #[allow(clippy::cast_possible_truncation)] // rounded
        match metric {
            DistanceMetric::Euclidean => Some(nearest as f32),
            // Rows of unit length: `||q - v||^2 = 2 - 2 * cos(q, v)`.
            DistanceMetric::Cosine => Some((1.0 - nearest * nearest / 2.0) as f32),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "sq8_units_tests.rs"]
mod tests;
