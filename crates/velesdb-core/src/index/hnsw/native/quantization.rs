//! Scalar Quantization (SQ8) for fast HNSW traversal.
//!
//! Based on VSAG paper (arXiv:2503.17911): dual-precision architecture
//! using int8 for graph traversal and float32 for final re-ranking.
//!
//! # Performance Benefits
//!
//! - **4x memory bandwidth reduction** during traversal
//! - **SIMD-friendly**: 32 int8 values fit in 256-bit register (vs 8 float32)
//! - **Cache efficiency**: More vectors fit in L1/L2 cache
//!
//! # Algorithm
//!
//! - Take the range of each dimension over the training rows, without the
//!   thousandth of the values at each end
//! - Scale all of them by the widest: `q = round((x - min) * 255 / widest)`
//! - Store the scale and the minimum of each dimension for reconstruction
//!
//! The scale is common to all dimensions because the distance adds the squared
//! differences of codes: with a scale of its own, a dimension that hardly varies
//! would count as much as the widest.
//!
//! # Safety (EPIC-032/US-007)
//!
//! All `as u32` casts in distance computation are proven safe:
//! - Input: u8 values in [0, 255]
//! - Difference: i32 in [-255, 255]
//! - Squared: i32 in [0, 65025] (always non-negative, fits in u32)

use std::sync::Arc;

// =============================================================================
// SIMD-optimized distance computation for int8 quantized vectors
// =============================================================================

/// Computes L2 squared distance between two quantized vectors using SIMD.
///
/// Iterates `chunks_exact` over an asserted equal-length pair so LLVM drops
/// every per-element bounds check and autovectorizes the hot loop (AVX2 on
/// x86_64, NEON `smlal` on aarch64) — the indexed version stayed scalar on
/// x86_64 and carried a bloated scalar tail on aarch64 (#1965).
///
/// # Performance
///
/// - **4x memory bandwidth reduction** vs float32
/// - **Better SIMD utilization**: 32 int8 fit in 256-bit register vs 8 float32
#[inline]
fn distance_l2_quantized_simd(a: &[u8], b: &[u8]) -> u32 {
    assert_eq!(a.len(), b.len());

    // Same 4-accumulator ILP shape as the hand-unrolled loop: lane i of each
    // 8-wide chunk lands in sums[i % 4], so results are bitwise-identical.
    let mut sums = [0u32; 4];
    let mut a_chunks = a.chunks_exact(8);
    let mut b_chunks = b.chunks_exact(8);
    for (ac, bc) in (&mut a_chunks).zip(&mut b_chunks) {
        for (i, (&x, &y)) in ac.iter().zip(bc).enumerate() {
            let d = i32::from(x) - i32::from(y);
            // SAFETY (EPIC-032/US-007): d in [-255, 255], so d*d in [0, 65025]
            // is always non-negative and fits in u32 (max 4,294,967,295)
            #[allow(clippy::cast_sign_loss)] // Proven non-negative: square of integer
            {
                sums[i % 4] += (d * d) as u32;
            }
        }
    }
    for (&x, &y) in a_chunks.remainder().iter().zip(b_chunks.remainder()) {
        let d = i32::from(x) - i32::from(y);
        // SAFETY (EPIC-032/US-007): d in [-255, 255], d*d in [0, 65025]
        #[allow(clippy::cast_sign_loss)]
        {
            sums[0] += (d * d) as u32;
        }
    }

    sums.iter().sum()
}

/// Computes asymmetric L2 distance: float32 query vs quantized candidate.
///
/// Uses precomputed lookup tables for efficient SIMD execution.
/// Based on VSAG paper's ADT (Asymmetric Distance Table) approach.
#[inline]
fn distance_l2_asymmetric_simd(
    query: &[f32],
    quantized: &[u8],
    min_vals: &[f32],
    inv_scales: &[f32],
) -> f32 {
    debug_assert_eq!(query.len(), quantized.len());
    debug_assert_eq!(query.len(), min_vals.len());
    debug_assert_eq!(query.len(), inv_scales.len());

    let chunks = query.len() / 4;
    let remainder = query.len() % 4;

    let (sum0, sum1, sum2, sum3) =
        asymmetric_chunked_sum(query, quantized, min_vals, inv_scales, chunks);

    let remainder_sum = asymmetric_remainder_sum(
        query,
        quantized,
        min_vals,
        inv_scales,
        chunks * 4,
        remainder,
    );

    (sum0 + sum1 + sum2 + sum3 + remainder_sum).sqrt()
}

/// Computes the main chunked (4-wide) sum for asymmetric L2 distance.
#[inline]
fn asymmetric_chunked_sum(
    query: &[f32],
    quantized: &[u8],
    min_vals: &[f32],
    inv_scales: &[f32],
    chunks: usize,
) -> (f32, f32, f32, f32) {
    let mut sum0: f32 = 0.0;
    let mut sum1: f32 = 0.0;
    let mut sum2: f32 = 0.0;
    let mut sum3: f32 = 0.0;

    for i in 0..chunks {
        let base = i * 4;

        let dq0 = f32::from(quantized[base]) * inv_scales[base] + min_vals[base];
        let dq1 = f32::from(quantized[base + 1]) * inv_scales[base + 1] + min_vals[base + 1];
        let dq2 = f32::from(quantized[base + 2]) * inv_scales[base + 2] + min_vals[base + 2];
        let dq3 = f32::from(quantized[base + 3]) * inv_scales[base + 3] + min_vals[base + 3];

        let d0 = query[base] - dq0;
        let d1 = query[base + 1] - dq1;
        let d2 = query[base + 2] - dq2;
        let d3 = query[base + 3] - dq3;

        sum0 += d0 * d0;
        sum1 += d1 * d1;
        sum2 += d2 * d2;
        sum3 += d3 * d3;
    }

    (sum0, sum1, sum2, sum3)
}

/// Computes the remainder sum for asymmetric L2 distance (elements not covered by 4-wide chunks).
#[inline]
fn asymmetric_remainder_sum(
    query: &[f32],
    quantized: &[u8],
    min_vals: &[f32],
    inv_scales: &[f32],
    base: usize,
    remainder: usize,
) -> f32 {
    let mut sum = 0.0_f32;
    for i in 0..remainder {
        let idx = base + i;
        let dq = f32::from(quantized[idx]) * inv_scales[idx] + min_vals[idx];
        let diff = query[idx] - dq;
        sum += diff * diff;
    }
    sum
}

/// Quantization parameters learned from training data.
///
/// This is the TRAINED quantizer the SQ8 HNSW backend runs
/// on — not to be confused with [`crate::quantization::QuantizedVector`],
/// the standalone per-vector min/max codec (each vector carries its own
/// range, no training, no shared parameters).
#[derive(Debug, Clone)]
pub struct ScalarQuantizer {
    /// Minimum value per dimension
    pub min_vals: Vec<f32>,
    /// Scale factor of each dimension: 255 / the widest range, the same for all
    pub scales: Vec<f32>,
    /// Inverse scale factor: 1 / scale (precomputed for fast dequantization)
    pub inv_scales: Vec<f32>,
    /// Vector dimension
    pub dimension: usize,
}

/// Quantized vector storage (int8 per dimension).
///
/// Codes only — the parameters they share live in the
/// [`ScalarQuantizer`] that produced them. Distinct from the
/// self-describing [`crate::quantization::QuantizedVector`] primitive,
/// which embeds a per-vector min/max instead.
#[derive(Debug, Clone)]
pub struct QuantizedVector {
    /// Quantized values [0, 255]
    pub data: Vec<u8>,
}

/// Quantized vector storage with shared quantizer reference.
#[derive(Debug, Clone)]
pub struct QuantizedVectorStore {
    /// Shared quantizer parameters
    quantizer: Arc<ScalarQuantizer>,
    /// Quantized vectors (flattened: node_id * dimension + dim_idx)
    data: Vec<u8>,
    /// Number of vectors stored
    count: usize,
}

impl ScalarQuantizer {
    /// Creates a new quantizer from training vectors.
    ///
    /// # Arguments
    ///
    /// * `vectors` - Training vectors the range of each dimension is taken from.
    ///   Of a thousand or more, a thousandth of the values is left out at each end:
    ///   a few rows far from all the others would otherwise set the scale.
    ///
    /// # Errors
    ///
    /// Returns `Error::InvalidQuantizerConfig` if `vectors` is empty or
    /// vectors have inconsistent dimensions.
    pub fn train(vectors: &[&[f32]]) -> crate::error::Result<Self> {
        if vectors.is_empty() {
            return Err(crate::error::Error::InvalidQuantizerConfig(
                "cannot train on empty vectors".to_string(),
            ));
        }
        let dimension = vectors[0].len();
        if !vectors.iter().all(|v| v.len() == dimension) {
            return Err(crate::error::Error::InvalidQuantizerConfig(
                "all vectors must have same dimension".to_string(),
            ));
        }

        let ranges = (0..dimension).map(|d| Self::range_of(vectors.iter().map(|v| v[d]).collect()));
        let (min_vals, max_vals): (Vec<f32>, Vec<f32>) = ranges.unzip();
        let extents = min_vals.iter().zip(&max_vals).map(|(min, max)| max - min);
        let widest = extents.fold(0.0, f32::max);
        // Rows all equal: any scale gives them the code 0.
        let scale = if widest < 1e-10 { 1.0 } else { 255.0 / widest };
        let scales = vec![scale; dimension];

        // Precompute inverse scales for fast dequantization
        let inv_scales: Vec<f32> = scales.iter().map(|&s| 1.0 / s).collect();

        Ok(Self {
            min_vals,
            scales,
            inv_scales,
            dimension,
        })
    }

    /// The lowest and the highest of `values`, the thousandth at each end left out.
    fn range_of(mut values: Vec<f32>) -> (f32, f32) {
        let cut = values.len() / 1_000;
        let last = values.len() - 1 - cut;
        let low = *values.select_nth_unstable_by(cut, f32::total_cmp).1;
        let high = *values.select_nth_unstable_by(last, f32::total_cmp).1;
        (low, high)
    }

    /// Whether every dimension has the same scale. Versions before 9.0.0 gave each
    /// its own, and the distance between their codes does not rank rows.
    pub(super) fn has_one_scale(&self) -> bool {
        self.scales
            .windows(2)
            .all(|pair| pair[0].to_bits() == pair[1].to_bits())
    }

    /// How many values of `vector` lie outside the range of the codes.
    pub(super) fn clamped(&self, vector: &[f32]) -> usize {
        let codes = vector.iter().zip(&self.min_vals).zip(&self.scales);
        codes
            .filter(|((value, min), scale)| !(-0.5..=255.5).contains(&((*value - *min) * *scale)))
            .count()
    }

    /// Quantizes a float32 vector to int8.
    #[must_use]
    pub fn quantize(&self, vector: &[f32]) -> QuantizedVector {
        debug_assert_eq!(vector.len(), self.dimension);

        let data: Vec<u8> = vector
            .iter()
            .zip(self.min_vals.iter())
            .zip(self.scales.iter())
            .map(|((&val, &min), &scale)| {
                let q = ((val - min) * scale).round();
                q.clamp(0.0, 255.0) as u8
            })
            .collect();

        QuantizedVector { data }
    }

    /// Dequantizes an int8 vector back to float32.
    #[must_use]
    pub fn dequantize(&self, quantized: &QuantizedVector) -> Vec<f32> {
        debug_assert_eq!(quantized.data.len(), self.dimension);

        quantized
            .data
            .iter()
            .zip(self.min_vals.iter())
            .zip(self.inv_scales.iter())
            .map(|((&q, &min), &inv_scale)| {
                // x = q * inv_scale + min (multiplication is faster than division)
                f32::from(q) * inv_scale + min
            })
            .collect()
    }

    /// Computes approximate L2 distance between quantized vectors.
    ///
    /// Faster than the float32 distance, thanks to SIMD efficiency.
    #[inline]
    #[must_use]
    pub fn distance_l2_quantized(&self, a: &QuantizedVector, b: &QuantizedVector) -> u32 {
        debug_assert_eq!(a.data.len(), b.data.len());
        distance_l2_quantized_simd(&a.data, &b.data)
    }

    /// Computes approximate L2 distance using raw slices (zero-copy).
    ///
    /// Useful for QuantizedVectorStore.get_slice() access pattern.
    #[inline]
    #[must_use]
    pub fn distance_l2_quantized_slice(&self, a: &[u8], b: &[u8]) -> u32 {
        debug_assert_eq!(a.len(), b.len());
        distance_l2_quantized_simd(a, b)
    }

    /// Computes approximate L2 distance: quantized vs float32 query.
    ///
    /// Asymmetric distance: query stays in float32, candidates in int8.
    /// This is the VSAG "ADT" (Asymmetric Distance Table) approach.
    #[inline]
    #[must_use]
    pub fn distance_l2_asymmetric(&self, query: &[f32], quantized: &QuantizedVector) -> f32 {
        debug_assert_eq!(query.len(), self.dimension);
        debug_assert_eq!(quantized.data.len(), self.dimension);

        distance_l2_asymmetric_simd(query, &quantized.data, &self.min_vals, &self.inv_scales)
    }

    /// Computes asymmetric L2 distance using raw slice (zero-copy).
    #[inline]
    #[must_use]
    pub fn distance_l2_asymmetric_slice(&self, query: &[f32], quantized: &[u8]) -> f32 {
        debug_assert_eq!(query.len(), self.dimension);
        debug_assert_eq!(quantized.len(), self.dimension);

        distance_l2_asymmetric_simd(query, quantized, &self.min_vals, &self.inv_scales)
    }
}

/// On-disk form of [`ScalarQuantizer`]: `inv_scales` is derived, so only the
/// trained `min_vals`/`scales` are persisted.
#[cfg(feature = "persistence")]
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedScalarQuantizer {
    dimension: usize,
    min_vals: Vec<f32>,
    scales: Vec<f32>,
}

/// Size cap for `sq8.idx`: 2 f32 vectors per dimension — even a 65 536-dim
/// quantizer is ~512 KiB, so anything past the cap is corruption, not data.
#[cfg(feature = "persistence")]
const MAX_SQ8_INDEX_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(feature = "persistence")]
impl ScalarQuantizer {
    /// Saves the trained quantizer to `<dir>/sq8.idx` using postcard with
    /// atomic write (parity with `RaBitQIndex::save` / `rabitq.idx`).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::Io`] if serialization or file I/O fails.
    pub fn save(&self, dir: &std::path::Path) -> Result<(), crate::error::Error> {
        let persisted = PersistedScalarQuantizer {
            dimension: self.dimension,
            min_vals: self.min_vals.clone(),
            scales: self.scales.clone(),
        };
        let data = postcard::to_allocvec(&persisted).map_err(|e| {
            crate::error::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("failed to serialize SQ8 quantizer: {e}"),
            ))
        })?;
        let final_path = dir.join("sq8.idx");
        crate::storage::atomic_write::atomic_write(&final_path, &data).map_err(|e| {
            crate::error::Error::Io(std::io::Error::new(
                e.kind(),
                format!("failed to write SQ8 quantizer: {e}"),
            ))
        })
    }

    /// Loads a trained quantizer from `<dir>/sq8.idx`. Returns `None` if the
    /// file doesn't exist.
    ///
    /// The decoded quantizer is validated so a corrupt artifact is rejected
    /// here rather than producing mismatched per-dimension indexing in the
    /// distance kernels.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::Io`] if deserialization or file I/O
    /// fails, or [`crate::error::Error::IndexCorrupted`] if the file exceeds
    /// the size cap or the decoded shape is inconsistent with `dimension`.
    pub fn load(dir: &std::path::Path) -> Result<Option<Self>, crate::error::Error> {
        let path = dir.join("sq8.idx");
        let Some(file_len) = crate::storage::presence::len_of(&path)? else {
            return Ok(None);
        };
        if file_len > MAX_SQ8_INDEX_BYTES {
            return Err(crate::error::Error::IndexCorrupted(format!(
                "SQ8 quantizer file is {file_len} bytes, exceeds cap {MAX_SQ8_INDEX_BYTES}"
            )));
        }
        let data = std::fs::read(&path)?;
        let persisted: PersistedScalarQuantizer = postcard::from_bytes(&data).map_err(|e| {
            crate::error::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("failed to deserialize SQ8 quantizer: {e}"),
            ))
        })?;
        Self::from_persisted(persisted).map(Some)
    }

    /// Validates a decoded artifact and rebuilds the derived `inv_scales`.
    fn from_persisted(persisted: PersistedScalarQuantizer) -> Result<Self, crate::error::Error> {
        let PersistedScalarQuantizer {
            dimension,
            min_vals,
            scales,
        } = persisted;
        if dimension == 0 {
            return Err(crate::error::Error::IndexCorrupted(
                "SQ8 quantizer has zero dimension".into(),
            ));
        }
        if min_vals.len() != dimension || scales.len() != dimension {
            return Err(crate::error::Error::IndexCorrupted(format!(
                "SQ8 quantizer shape mismatch: {} min_vals / {} scales for dimension {dimension}",
                min_vals.len(),
                scales.len()
            )));
        }
        // A zero, negative, or non-finite scale cannot come from `train`
        // (which floors the range at 255/epsilon or pins scale to 1.0) —
        // reject rather than let `1.0 / scale` poison every distance.
        if min_vals.iter().any(|v| !v.is_finite())
            || scales.iter().any(|s| !s.is_finite() || *s <= 0.0)
        {
            return Err(crate::error::Error::IndexCorrupted(
                "SQ8 quantizer contains non-finite or non-positive parameters".into(),
            ));
        }
        let inv_scales: Vec<f32> = scales.iter().map(|&s| 1.0 / s).collect();
        Ok(Self {
            min_vals,
            scales,
            inv_scales,
            dimension,
        })
    }
}

impl QuantizedVectorStore {
    /// Creates a new quantized vector store.
    #[must_use]
    pub fn new(quantizer: Arc<ScalarQuantizer>, capacity: usize) -> Self {
        let dimension = quantizer.dimension;
        Self {
            quantizer,
            data: Vec::with_capacity(capacity * dimension),
            count: 0,
        }
    }

    /// Adds a vector to the store (quantizes it first).
    pub fn push(&mut self, vector: &[f32]) {
        let quantized = self.quantizer.quantize(vector);
        self.data.extend(quantized.data);
        self.count += 1;
    }

    /// Gets a quantized vector by index.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<QuantizedVector> {
        if index >= self.count {
            return None;
        }
        let start = index * self.quantizer.dimension;
        let end = start + self.quantizer.dimension;
        Some(QuantizedVector {
            data: self.data[start..end].to_vec(),
        })
    }

    /// Gets raw slice for a quantized vector (zero-copy).
    #[must_use]
    pub fn get_slice(&self, index: usize) -> Option<&[u8]> {
        if index >= self.count {
            return None;
        }
        let start = index * self.quantizer.dimension;
        let end = start + self.quantizer.dimension;
        Some(&self.data[start..end])
    }

    /// Returns the number of vectors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns true if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns reference to quantizer.
    #[must_use]
    pub fn quantizer(&self) -> &ScalarQuantizer {
        &self.quantizer
    }
}
