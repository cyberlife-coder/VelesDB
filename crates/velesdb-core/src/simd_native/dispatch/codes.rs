//! Squared L2 distance from a query to rows of `u8` codes, each dimension by its own
//! weight.

#[cfg(target_arch = "x86_64")]
use super::{simd_level, SimdLevel};
use std::ops::RangeInclusive;

/// How many codes are read at once.
pub(crate) const BLOCK: usize = 32;

/// How many blocks add up before a 32-bit sum could overflow: two squares of at most
/// 11,585 each, on 16 sums.
pub(crate) const BLOCKS_A_SUM: usize = 8;

/// The greatest weight: the code 255 is then worth 4,095 at most.
pub(crate) const MAX_WEIGHT: u16 = 4_096;

/// The values a query may have: none is farther than 11,585 from 0 or from 4,095.
pub(crate) const VALUES: RangeInclusive<f32> = -7_490.0..=11_585.0;

/// What each dimension of a block adds to a code, in parts of which a step has 256.
///
/// What a code is worth is rounded down. Dimensions that all have the same code and the
/// same weight would lose as much each, and the losses would add up. These parts are
/// spread evenly, so that they lose from nothing to one, and half of one on average.
pub(crate) const PARTS: [u8; BLOCK] = {
    let mut parts = [0; BLOCK];
    let mut at = 0_u8;
    while (at as usize) < BLOCK {
        parts[at as usize] = at.reverse_bits() | (at & 7);
        at += 1;
    }
    parts
};

/// What `code` is worth in the dimension `at` of `weight`, at most [`MAX_WEIGHT`].
#[inline]
pub(crate) fn worth(code: u8, at: usize, weight: u16) -> u16 {
    let code = u16::from_be_bytes([code, PARTS[at % BLOCK]]);
    #[allow(clippy::cast_possible_truncation)] // the high half of 32 bits
    let worth = ((u32::from(code) * u32::from(weight)) >> 16) as u16;
    worth
}

/// The values of a query in [`BLOCK`] dimensions, and the weights of the codes there.
#[repr(align(64))]
#[derive(Debug, Clone)]
pub(crate) struct Block {
    pub(crate) values: [[i16; BLOCK / 2]; 2],
    pub(crate) weights: [[u16; BLOCK / 2]; 2],
}

/// A query, ready to be compared with rows of codes.
#[derive(Debug, Clone)]
pub(crate) struct WeighedQuery {
    blocks: Vec<Block>,
    dimension: usize,
    /// Whether the dimensions of a block are in the order the AVX2 kernel reads them.
    is_interleaved: bool,
}

impl WeighedQuery {
    /// The value of the query and the weight of the codes in each of `dimension`
    /// dimensions. Values are within [`VALUES`], weights at most [`MAX_WEIGHT`].
    pub(crate) fn new(dimension: usize, of: impl FnMut(usize) -> (i16, u16)) -> Self {
        Self::laid_out(has_avx2(), dimension, of)
    }

    fn laid_out(
        is_interleaved: bool,
        dimension: usize,
        mut of: impl FnMut(usize) -> (i16, u16),
    ) -> Self {
        let block = |first: usize| {
            let mut block = Block {
                values: [[0; BLOCK / 2]; 2],
                weights: [[0; BLOCK / 2]; 2],
            };
            for at in 0..BLOCK.min(dimension - first) {
                let place = if is_interleaved { interleaved(at) } else { at };
                let (value, weight) = of(first + at);
                block.values.as_flattened_mut()[place] = value;
                block.weights.as_flattened_mut()[place] = weight;
            }
            block
        };
        Self {
            blocks: (0..dimension).step_by(BLOCK).map(block).collect(),
            dimension,
            is_interleaved,
        }
    }

    /// The sum over the dimensions of the square of the value less what the code
    /// is [`worth`].
    ///
    /// # Panics
    ///
    /// Panics if `codes` has not one code per dimension.
    #[inline]
    pub(crate) fn squared_l2(&self, codes: &[u8]) -> u64 {
        assert_eq!(codes.len(), self.dimension, "one code per dimension");
        let (whole, rest) = codes.as_chunks::<BLOCK>();
        let (first, last) = self.blocks.split_at(whole.len());
        let sum = self.sum_over(first, whole);
        if rest.is_empty() {
            return sum;
        }
        let mut padded = [0; BLOCK];
        padded[..rest.len()].copy_from_slice(rest);
        sum + self.sum_over(last, &[padded])
    }

    #[inline]
    fn sum_over(&self, blocks: &[Block], codes: &[[u8; BLOCK]]) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if self.is_interleaved {
            // SAFETY: the kernel requires AVX2.
            // - Condition 1: `new` lays a query out this way only if `has_avx2()`.
            // Reason: the compiler builds for a CPU without AVX2.
            return unsafe { crate::simd_native::weighed_squared_l2_avx2(blocks, codes) };
        }
        weighed_squared_l2_portable(blocks, codes)
    }
}

#[cfg(target_arch = "x86_64")]
fn has_avx2() -> bool {
    matches!(simd_level(), SimdLevel::Avx512 | SimdLevel::Avx2)
}

#[cfg(not(target_arch = "x86_64"))]
const fn has_avx2() -> bool {
    false
}

/// Where the AVX2 kernel has the dimension `at` of a block: it widens the first
/// eight bytes of each half of a register, then the last eight of each.
const fn interleaved(at: usize) -> usize {
    match at / 8 {
        1 => at + 8,
        2 => at - 8,
        _ => at,
    }
}

/// The distance left to the compiler, which uses the vectors every CPU of the target
/// has. Written in 16-bit steps that it turns into them.
fn weighed_squared_l2_portable(blocks: &[Block], codes: &[[u8; BLOCK]]) -> u64 {
    let mut total = 0;
    for (blocks, codes) in blocks.chunks(BLOCKS_A_SUM).zip(codes.chunks(BLOCKS_A_SUM)) {
        let mut sums = [0_i32; BLOCK / 2];
        for (block, codes) in blocks.iter().zip(codes) {
            add_squares(&mut sums, block, codes);
        }
        total += sums
            .iter()
            .map(|sum| u64::from(sum.unsigned_abs()))
            .sum::<u64>();
    }
    total
}

#[inline]
fn add_squares(sums: &mut [i32; BLOCK / 2], block: &Block, codes: &[u8; BLOCK]) {
    let (values, weights) = (block.values.as_flattened(), block.weights.as_flattened());
    let mut apart = [0_i16; BLOCK];
    for (at, (apart, ((&value, &weight), &code))) in
        (apart.iter_mut().zip(values.iter().zip(weights).zip(codes))).enumerate()
    {
        *apart = value.wrapping_sub_unsigned(worth(code, at, weight));
    }
    for (sum, pair) in sums.iter_mut().zip(apart.as_chunks::<2>().0) {
        let [a, b] = pair.map(i32::from);
        *sum += a * a + b * b;
    }
}

#[cfg(test)]
#[path = "codes_tests.rs"]
mod tests;
