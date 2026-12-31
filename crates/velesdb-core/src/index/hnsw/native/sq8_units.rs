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

/// The unit of a quantizer, and the weight of a step of each dimension.
#[derive(Debug, Clone)]
pub(super) struct Units {
    unit: f64,
    weights: Vec<u16>,
    /// The farthest from its code a row can be and be known by it.
    tolerance: f32,
}

impl Units {
    pub(super) fn of(quantizer: &ScalarQuantizer) -> Self {
        let steps = || quantizer.inv_scales.iter().map(|&step| f64::from(step));
        let unit = steps().fold(0.0, f64::max) * WEIGHT_ONE / f64::from(MAX_WEIGHT);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to MAX_WEIGHT
        let weights: Vec<u16> = steps()
            .map(|step| (step / unit * WEIGHT_ONE).round() as u16)
            .collect();
        // Half a step in each dimension, and the half unit a worth is rounded by. A
        // row within the range of its codes is nearer than that but by exception.
        let rounded = weights.iter().filter(|&&weight| weight > 0).map(|_| unit);
        let squares: f64 = steps().chain(rounded).map(|step| step * step / 4.0).sum();
        #[allow(clippy::cast_possible_truncation)] // rounded
        let tolerance = squares.sqrt() as f32;
        Self {
            unit,
            weights,
            tolerance,
        }
    }

    /// The farthest from its code a row can be and be known by it.
    pub(super) const fn tolerance(&self) -> f32 {
        self.tolerance
    }

    /// Whether `codes` are nearer to `row` than the tolerance.
    pub(super) fn stand_for(&self, quantizer: &ScalarQuantizer, codes: &[u8], row: &[f32]) -> bool {
        #[allow(clippy::cast_possible_truncation)] // rounded
        let unit = self.unit as f32;
        let weighed = codes.iter().zip(&self.weights);
        let apart = |((value, min), (&code, &weight)): ((&f32, &f32), (&u8, &u16))| {
            let stands_at = (f32::from(worth(code, weight)) + middle(weight)) * unit;
            let apart = value - min - stands_at;
            apart * apart
        };
        let squares: f32 = (row.iter().zip(&quantizer.min_vals).zip(weighed))
            .map(apart)
            .sum();
        squares <= self.tolerance * self.tolerance
    }

    /// `query` in units, or `None` when it is too far from the range of the codes to
    /// be counted in them.
    pub(super) fn query(&self, quantizer: &ScalarQuantizer, query: &[f32]) -> Option<Sq8Query> {
        let mut values = Vec::with_capacity(query.len());
        let (mut fixed, mut lost) = (0.0, 0.0);
        for ((value, min), &weight) in query.iter().zip(&quantizer.min_vals).zip(&self.weights) {
            let at = (f64::from(*value) - f64::from(*min)) / self.unit - f64::from(middle(weight));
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
            doubt: f64::from(self.tolerance) + lost.sqrt() * self.unit,
        })
    }
}

/// Where in the unit it is rounded down to a worth stands: a code without a weight
/// is worth 0 exactly.
const fn middle(weight: u16) -> f32 {
    if weight == 0 {
        0.0
    } else {
        0.5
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
    /// The most a distance by the codes can be off.
    doubt: f64,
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
    /// rank as L2 does.
    pub(super) fn best_score(&self, metric: DistanceMetric, distance: u64) -> Option<f32> {
        #[allow(clippy::cast_precision_loss)]
        let measured = (distance as f64).sqrt() * self.unit;
        let nearest = (measured - self.doubt).max(0.0);
        #[allow(clippy::cast_possible_truncation)] // rounded
        match metric {
            DistanceMetric::Euclidean => Some(nearest as f32),
            // Rows of unit length: `||q - v||^2 = 2 - 2 * cos(q, v)`.
            DistanceMetric::Cosine => Some((1.0 - nearest * nearest / 2.0) as f32),
            _ => None,
        }
    }

    /// Whether the codes can measure how far a row of `score` is: it is farther than
    /// they can be off.
    pub(super) fn measures(&self, metric: DistanceMetric, score: f32) -> bool {
        let score = f64::from(score);
        match metric {
            DistanceMetric::Euclidean => score > self.doubt,
            DistanceMetric::Cosine => 2.0 - 2.0 * score > self.doubt * self.doubt,
            _ => true,
        }
    }
}

#[cfg(test)]
#[path = "sq8_units_tests.rs"]
mod tests;
