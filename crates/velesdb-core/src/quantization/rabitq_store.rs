//! Contiguous storage for `RaBitQ`-encoded vectors.
//!
//! Split layout: binary codes (`u64` words) and the terms that rank a row
//! beside its bits are stored in separate contiguous arrays, so the XOR +
//! popcount loop touches only the bits.
//!
//! # Memory Layout
//!
//! ```text
//! bits_data:    [vec0_w0, vec0_w1, ..., vec0_wN, vec1_w0, ...]
//! terms:        [terms0, terms1, ...]
//! ```

use super::rabitq_estimate::{PreparedQuery, RowTerms};
use super::RaBitQIndex;
use crate::distance::DistanceMetric;

/// Contiguous storage for `RaBitQ`-encoded vectors with split layout.
///
/// It ranks its rows as its metric does: by inner product under `DotProduct`,
/// by L2 distance otherwise.
#[derive(Debug)]
pub struct RaBitQVectorStore {
    /// Contiguous binary codes: `[count * words_per_vector]` u64 words.
    bits_data: Vec<u64>,
    /// What ranks a row beside its bits, one per vector.
    terms: Vec<RowTerms>,
    /// Number of u64 words per vector (`ceil(dimension / 64)`).
    words_per_vector: usize,
    /// Original vector dimension.
    dimension: usize,
    /// Number of vectors stored.
    count: usize,
    metric: DistanceMetric,
}

impl RaBitQVectorStore {
    /// Creates a new store with pre-allocated capacity.
    ///
    /// # Arguments
    ///
    /// * `metric` - What the rows are ranked by
    /// * `dimension` - Vector dimension (determines `words_per_vector`)
    /// * `capacity` - Expected number of vectors (for pre-allocation)
    #[must_use]
    pub fn new(metric: DistanceMetric, dimension: usize, capacity: usize) -> Self {
        let words_per_vector = dimension.div_ceil(64);
        Self {
            bits_data: Vec::with_capacity(capacity * words_per_vector),
            terms: Vec::with_capacity(capacity),
            words_per_vector,
            dimension,
            count: 0,
            metric,
        }
    }

    /// Encodes `vector` and appends it.
    ///
    /// # Errors
    ///
    /// Returns an error when `vector` has not the dimension of `quantizer`.
    pub fn push(&mut self, quantizer: &RaBitQIndex, vector: &[f32]) -> crate::error::Result<()> {
        let encoded = quantizer.encode(vector)?;
        self.terms
            .push(if self.metric == DistanceMetric::DotProduct {
                RowTerms::by_inner_product(encoded.correction, quantizer.lean(vector))
            } else {
                RowTerms::by_distance(encoded.correction)
            });
        self.bits_data.extend_from_slice(&encoded.bits);
        self.count += 1;
        Ok(())
    }

    /// Returns a zero-copy slice of the binary codes for vector at `index`.
    #[must_use]
    pub fn get_bits_slice(&self, index: usize) -> Option<&[u64]> {
        if index >= self.count {
            return None;
        }
        let start = index * self.words_per_vector;
        let end = start + self.words_per_vector;
        Some(&self.bits_data[start..end])
    }

    /// The rank of the vector at `index` for `query`, the best having the
    /// least. Ranks compare with each other only: they are no distance.
    #[must_use]
    pub fn rank(&self, query: &PreparedQuery, index: usize) -> Option<f32> {
        let terms = *self.terms.get(index)?;
        Some(query.rank(self.get_bits_slice(index)?, terms))
    }

    /// Prefetches the bits data for `index` into the L1 cache.
    ///
    /// Call this 2-3 neighbors ahead in the graph traversal loop to hide
    /// memory latency. No-op if the index is out of bounds.
    #[inline]
    pub fn prefetch(&self, index: usize) {
        if index < self.count {
            let start = index * self.words_per_vector;
            crate::simd_native::prefetch_vector_u64(&self.bits_data[start..]);
        }
    }

    /// Returns the number of stored vectors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` if no vectors are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns the original vector dimension.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.dimension
    }
}

#[cfg(test)]
#[path = "rabitq_store_tests.rs"]
mod tests;
