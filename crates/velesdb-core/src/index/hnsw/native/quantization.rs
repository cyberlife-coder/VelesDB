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
//! - Take the range of each dimension on the middle of the training values
//!   ([`super::sq8_training`])
//! - Scale each to a byte: `q = round((x - min) * scale)`
//! - Store the scale and the minimum of each dimension for reconstruction
//! - Keep the vector of a row its codes do not stand for
//!
//! A step of the codes is worth more in a dimension that varies more: the distance
//! counts it for that ([`super::sq8_units`]).

use super::layer::NodeId;
use super::sq8_units::{Sq8Query, Units};
use rustc_hash::FxHashMap;
use std::sync::Arc;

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
    /// Scale factor of each dimension: 255 / the width of its range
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
///
/// A row its codes do not stand for, because a value of it is far out of the range of
/// the quantizer, keeps its vector beside them.
#[derive(Debug, Clone)]
pub struct QuantizedVectorStore {
    /// Shared quantizer parameters
    quantizer: Arc<ScalarQuantizer>,
    /// What a step of the codes is worth in each dimension
    units: Units,
    /// Quantized vectors (flattened: node_id * dimension + dim_idx)
    data: Vec<u8>,
    /// Number of vectors stored
    count: usize,
    /// The vectors of the rows their codes do not stand for
    kept: FxHashMap<NodeId, Box<[f32]>>,
    /// A bit per row: whether it is among `kept`
    is_kept: Vec<u64>,
}

impl ScalarQuantizer {
    /// Creates a new quantizer from training vectors.
    ///
    /// # Arguments
    ///
    /// * `vectors` - Training vectors the range of each dimension is taken from.
    ///   Values far from the middle ones are left out: the rows that hold them are
    ///   compared by their vectors.
    ///
    /// # Errors
    ///
    /// Returns `Error::InvalidQuantizerConfig` if `vectors` is empty, if
    /// vectors have inconsistent dimensions, or if a value is not finite.
    pub fn train(vectors: &[&[f32]]) -> crate::error::Result<Self> {
        super::sq8_training::trained_on(vectors)
    }

    /// The quantizer of these minimums and scales, one of each per dimension.
    pub(super) fn of_scales(min_vals: Vec<f32>, scales: Vec<f32>) -> Self {
        Self {
            inv_scales: scales.iter().map(|&scale| 1.0 / scale).collect(),
            dimension: min_vals.len(),
            min_vals,
            scales,
        }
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
    /// file doesn't exist, or if the ranges of its quantizer are too wide for any
    /// code: versions before 9.0.0 could save such a one.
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
        // The width of a range past the greatest `f32` was infinite, its scale 0.
        if persisted.scales.contains(&0.0) {
            tracing::warn!(
                "sq8.idx has ranges too wide for any code: the next insertion trains another"
            );
            return Ok(None);
        }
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
        // No training gives a negative or a non-finite scale: reject rather than let
        // `1.0 / scale` poison every distance.
        if min_vals.iter().any(|v| !v.is_finite())
            || scales.iter().any(|s| !s.is_finite() || *s <= 0.0)
        {
            return Err(crate::error::Error::IndexCorrupted(
                "SQ8 quantizer contains non-finite or non-positive parameters".into(),
            ));
        }
        Ok(Self::of_scales(min_vals, scales))
    }
}

impl QuantizedVectorStore {
    /// Creates a new quantized vector store.
    #[must_use]
    pub fn new(quantizer: Arc<ScalarQuantizer>, capacity: usize) -> Self {
        let dimension = quantizer.dimension;
        Self {
            units: Units::of(&quantizer),
            quantizer,
            data: Vec::with_capacity(capacity * dimension),
            count: 0,
            kept: FxHashMap::default(),
            is_kept: Vec::new(),
        }
    }

    /// Adds a vector to the store (quantizes it first).
    pub fn push(&mut self, vector: &[f32]) {
        let codes = self.quantizer.quantize(vector).data;
        let (word, bit) = place_of(self.count);
        if bit == 0 {
            self.is_kept.push(0);
        }
        if !self.units.stand_for(&self.quantizer, &codes, vector) {
            self.kept.insert(self.count, vector.into());
            self.is_kept[word] |= 1 << bit;
        }
        self.data.extend(codes);
        self.count += 1;
    }

    /// The squared distance from `query` to the row `index`, in the squared units of
    /// the query: by its codes, or by its vector where they do not stand for it.
    #[inline]
    pub(super) fn distance(&self, query: &Sq8Query, index: NodeId) -> Option<u64> {
        let (word, bit) = place_of(index);
        if self.is_kept.get(word)? & (1 << bit) != 0 {
            return self.kept.get(&index).map(|row| query.to_row(row));
        }
        self.get_slice(index).map(|codes| query.to_codes(codes))
    }

    /// `query` ready for [`Self::distance`]. `None` when it is too far from the range
    /// of the codes to be compared with them.
    pub(super) fn query(&self, query: &[f32]) -> Option<Sq8Query> {
        self.units.query(&self.quantizer, query)
    }

    /// How many rows keep their vector.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.kept.len()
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

/// The word and the bit of the row `index` in a set of a bit per row.
const fn place_of(index: NodeId) -> (usize, usize) {
    (index / 64, index % 64)
}
