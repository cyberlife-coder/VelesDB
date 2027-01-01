//! AVX2 squared L2 distance from a query to weighed `u8` codes.

use crate::simd_native::codes::{Block, BLOCK, BLOCKS_A_SUM, PARTS};
use std::arch::x86_64::{
    __m256i, _mm256_add_epi32, _mm256_add_epi64, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_mulhi_epu16, _mm256_setzero_si256, _mm256_storeu_si256, _mm256_sub_epi16,
    _mm256_unpackhi_epi32, _mm256_unpackhi_epi8, _mm256_unpacklo_epi32, _mm256_unpacklo_epi8,
};

/// The sum over `blocks` of the squares of their values less what `codes` are worth.
///
/// A code is widened into the high byte of 16 bits, the part its dimension adds to it
/// in the low one, so that the high half of its product by the weight is its worth. The
/// values and weights of a block are in the order this widening gives. A machine with
/// AVX-512 runs it as well: twice the width measured no faster.
///
/// # Safety
///
/// The CPU supports AVX2.
#[target_feature(enable = "avx2")]
pub(crate) fn weighed_squared_l2_avx2(blocks: &[Block], codes: &[[u8; BLOCK]]) -> u64 {
    let zero = _mm256_setzero_si256();
    let parts = load(&PARTS);
    let mut total = zero;
    for (blocks, codes) in blocks.chunks(BLOCKS_A_SUM).zip(codes.chunks(BLOCKS_A_SUM)) {
        let mut sums = zero;
        let mut more = zero;
        for (block, codes) in blocks.iter().zip(codes) {
            let ([value, values], [weight, weights]) = (&block.values, &block.weights);
            let codes = load(codes);
            let low = _mm256_unpacklo_epi8(parts, codes);
            let high = _mm256_unpackhi_epi8(parts, codes);
            sums = _mm256_add_epi32(sums, squares(load(value), load(weight), low));
            more = _mm256_add_epi32(more, squares(load(values), load(weights), high));
        }
        // 32 squares of at most 11,585 still fit 32 bits without a sign.
        let sums = _mm256_add_epi32(sums, more);
        let (low, high) = (
            _mm256_unpacklo_epi32(sums, zero),
            _mm256_unpackhi_epi32(sums, zero),
        );
        total = _mm256_add_epi64(total, _mm256_add_epi64(low, high));
    }
    let mut lanes = [0_u64; 4];
    // SAFETY: `_mm256_storeu_si256` writes 32 bytes at any alignment.
    // - Condition 1: `lanes` is 32 bytes long.
    // Reason: the lanes are added as plain integers.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), total) };
    lanes.iter().sum()
}

/// `(value - worth)^2`, added two by two.
///
/// # Safety
///
/// The CPU supports AVX2.
#[target_feature(enable = "avx2")]
#[inline]
fn squares(values: __m256i, weights: __m256i, codes: __m256i) -> __m256i {
    let apart = _mm256_sub_epi16(values, _mm256_mulhi_epu16(codes, weights));
    _mm256_madd_epi16(apart, apart)
}

/// 32 bytes of integers, in one register.
///
/// # Safety
///
/// The CPU supports AVX2.
#[target_feature(enable = "avx2")]
#[inline]
fn load<T: Copy + Into<i32>, const N: usize>(integers: &[T; N]) -> __m256i {
    const { assert!(size_of::<[T; N]>() == 32) };
    // SAFETY: `_mm256_loadu_si256` reads 32 bytes at any alignment.
    // - Condition 1: `integers` is a reference to 32 bytes, asserted above, all of
    //   them initialized: `T` is an integer, `u8`, `i16` or `u16`.
    // Reason: there is no load from an array without a pointer.
    unsafe { _mm256_loadu_si256(integers.as_ptr().cast()) }
}
