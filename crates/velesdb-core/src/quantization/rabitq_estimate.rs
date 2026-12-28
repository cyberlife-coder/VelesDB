//! What a `RaBitQ` code tells of a distance.
//!
//! A row is kept as one bit a coordinate, the sign it has once rotated. Two
//! estimates of the cosine of its angle to a query come from there:
//!
//! - The estimate of arXiv:2405.12497, section 3.3: the product of the query with
//!   the signs. The query of a search is not kept, so it is rounded to
//!   [`QUERY_BITS`] a coordinate: one bit would add an error as large as the
//!   row's own and save nothing.
//! - The share of the signs that differ from the query's, which is the angle over
//!   π. The highest bit of a rounded coordinate is its sign, so this one costs
//!   nothing more.
//!
//! The error of the second falls faster as the angle does, and it is the better
//! one below a quarter of a radian. It is the only one read under
//! [`CLOSE`], the first is past [`APART`], and between the two each has its
//! part.

use super::rabitq::RaBitQCorrection;
use crate::simd_native::hamming_binary_native;
use std::f32::consts::PI;

/// Bits a coordinate of the query is rounded to. The paper finds nothing to
/// gain past four.
const QUERY_BITS: usize = 4;

/// The highest level [`QUERY_BITS`] can say.
const TOP_LEVEL: u8 = (1 << QUERY_BITS) - 1;

/// The angle, in radians, under which only the signs that differ are read.
const CLOSE: f32 = 0.1;

/// The angle past which only the product with the signs is.
const APART: f32 = 0.55;

/// A query made ready to be compared with many codes.
///
/// A coordinate at level `l` of `0..=TOP_LEVEL` stands for the value
/// `(2l - TOP_LEVEL) · step`, and a bit of a code for a sign. The sum of their
/// products is then read from the bits that differ, one bit of the levels at a
/// time.
pub struct PreparedQuery {
    /// The lowest bit of every level, then the next one, each packed as a code.
    planes: Vec<u64>,
    /// Words a code is packed in.
    words: usize,
    dimension: u32,
    /// Twice the query's norm, by `step`, over the root of the dimension.
    scale: f32,
    /// By the number of signs that differ, as long as they count.
    by_signs: Vec<BySigns>,
    /// Squared L2 norm of the centered query.
    norm_sq: f32,
}

/// What a number of signs that differ tells of a row.
struct BySigns {
    /// The part this estimate has.
    part: f32,
    /// Twice the inner product of the query with a row of norm one.
    product: f32,
}

/// What ranks a row beside its bits.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowTerms {
    /// The row's centered norm.
    norm: f32,
    /// That norm over how well the row's bits follow it.
    slope: f32,
    /// The part of the rank no query changes.
    own: f32,
}

impl RowTerms {
    /// Ranks a row by its squared L2 distance, less the query's squared norm.
    pub(crate) fn by_distance(correction: RaBitQCorrection) -> Self {
        Self::new(correction, correction.vector_norm * correction.vector_norm)
    }

    /// Ranks a row by minus twice its inner product with the query, less what
    /// the query alone decides. `lean` is the inner product of the centered row
    /// with the centroid.
    #[cfg(feature = "persistence")]
    pub(crate) fn by_inner_product(correction: RaBitQCorrection, lean: f32) -> Self {
        Self::new(correction, -2.0 * lean)
    }

    fn new(correction: RaBitQCorrection, own: f32) -> Self {
        Self {
            norm: correction.vector_norm,
            slope: correction.vector_norm / correction.quantization_ip,
            own,
        }
    }
}

impl PreparedQuery {
    /// Rounds the `rotated` direction of a query whose centered norm is `norm`.
    pub(super) fn new(norm: f32, rotated: &[f32]) -> Self {
        let words = rotated.len().div_ceil(64);
        let top = f32::from(TOP_LEVEL);
        let step = rotated.iter().fold(0.0f32, |max, v| max.max(v.abs())) / top;
        let mut planes = vec![0u64; words * QUERY_BITS];
        for (i, value) in rotated.iter().enumerate() {
            // Reason: the clamp leaves a whole number from 0 to 15.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let level = f32::midpoint(value / step, top).round().clamp(0.0, top) as u64;
            for (bit, plane) in planes.chunks_exact_mut(words).enumerate() {
                plane[i / 64] |= (level >> bit & 1) << (i % 64);
            }
        }
        // Reason: a dimension is far below 2^23.
        #[allow(clippy::cast_precision_loss)]
        let dimension = rotated.len() as f32;
        Self {
            planes,
            words,
            // Reason: a dimension fits in u32.
            #[allow(clippy::cast_possible_truncation)]
            dimension: rotated.len() as u32,
            scale: 2.0 * norm * step / dimension.sqrt(),
            by_signs: BySigns::table(norm, dimension),
            norm_sq: norm * norm,
        }
    }

    /// The rank of the row whose code is `bits`, the nearest having the least.
    pub(crate) fn rank(&self, bits: &[u64], terms: RowTerms) -> f32 {
        let (signs, sum) = self.compare(bits);
        // Reason: at most 15 times the dimension.
        #[allow(clippy::cast_precision_loss)]
        let product = self.scale * terms.slope * sum as f32;
        let product = match self.by_signs.get(signs) {
            Some(by_signs) => {
                (by_signs.product * terms.norm - product).mul_add(by_signs.part, product)
            }
            None => product,
        };
        terms.own - product
    }

    /// The estimated L2 distance to a row, from its code.
    pub(super) fn distance(&self, bits: &[u64], correction: RaBitQCorrection) -> f32 {
        let rank = self.rank(bits, RowTerms::by_distance(correction));
        (self.norm_sq + rank).max(0.0).sqrt()
    }

    /// The number of signs that differ, and the sum over the coordinates of the
    /// query's value, in steps, by the sign the code gives.
    fn compare(&self, bits: &[u64]) -> (usize, i64) {
        let (mut signs, mut differing) = (0, 0);
        for (bit, plane) in self.planes.chunks_exact(self.words).enumerate() {
            // A bit set past the dimension, which no encoder writes, must not
            // count for more than there are coordinates.
            signs = hamming_binary_native(plane, bits).min(self.dimension);
            differing += i64::from(signs << bit);
        }
        let all = i64::from(TOP_LEVEL) * i64::from(self.dimension);
        (signs as usize, all - 2 * differing)
    }
}

impl BySigns {
    fn table(norm: f32, dimension: f32) -> Vec<Self> {
        (0u16..=u16::MAX)
            .map(|signs| PI * f32::from(signs) / dimension)
            .take_while(|angle| *angle < APART)
            .map(|angle| Self {
                part: ((APART - angle) / (APART - CLOSE)).min(1.0),
                product: 2.0 * norm * angle.cos(),
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "rabitq_estimate_tests.rs"]
mod tests;
