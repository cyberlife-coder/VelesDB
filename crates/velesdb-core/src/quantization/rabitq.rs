//! `RaBitQ`: Randomized Binary Quantization for 32x vector compression.
//!
//! Based on arXiv:2405.12497, `RaBitQ` encodes vectors as D-bit binary codes
//! packed in `Vec<u64>` with scalar correction factors. What they tell of a
//! distance is in [`super::rabitq_estimate`].
//!
//! ## Compression
//!
//! | Metric | f32 | RaBitQ |
//! |--------|-----|--------|
//! | RAM/vector (768d) | 3 KB | ~96 bytes + 12 bytes to rank it |
//! | Compression ratio | 1x | 32x |

use super::rabitq_estimate::PreparedQuery;
use crate::error::Error;
#[cfg(feature = "persistence")]
use crate::storage::atomic_write::atomic_write;
use serde::{Deserialize, Serialize};

/// Scalar correction factors for a `RaBitQ`-encoded vector.
///
/// `vector_norm` restores the metric scale during distance estimation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RaBitQCorrection {
    /// L2 norm of the centered vector before binarization.
    pub vector_norm: f32,
    /// Inner product between the binary reconstruction (`±1/√D` scaled) and
    /// the rotated normalized vector: how well the bits follow the vector,
    /// 1.0 at best. The estimate divides by it.
    pub quantization_ip: f32,
}

/// Binary-quantized vector with scalar correction factors.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaBitQVector {
    /// Binary codes packed in u64 words. Length = `ceil(D / 64)`.
    pub bits: Vec<u64>,
    /// Affine correction factors used to recover an accurate distance estimate.
    pub correction: RaBitQCorrection,
}

/// `RaBitQ` index holding the random rotation matrix and dataset centroid.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaBitQIndex {
    /// Random orthogonal rotation matrix (flattened `D x D`, row-major).
    pub rotation: Vec<f32>,
    /// Dataset centroid for centering.
    pub centroid: Vec<f32>,
    /// Vector dimension.
    pub dimension: usize,
}

/// Pack sign bits of a float slice into u64 words.
///
/// Bit `i` of word `w` is 1 if `values[w*64 + i] >= 0.0`.
/// The output length is `ceil(dim / 64)`. Padding bits in the last word are
/// always zero (values beyond `dim` are not written): a bit set there would count
/// as a coordinate.
#[must_use]
pub(crate) fn signs_to_bits(values: &[f32], dim: usize) -> Vec<u64> {
    let num_words = dim.div_ceil(64);
    let mut bits = vec![0u64; num_words];
    for (i, &v) in values.iter().take(dim).enumerate() {
        if v >= 0.0 {
            let word = i / 64;
            let bit = i % 64;
            bits[word] |= 1u64 << bit;
        }
    }
    bits
}

/// Apply a flat row-major rotation matrix to a vector.
///
/// Computes `result[i] = sum_j rotation[i * dim + j] * vector[j]` for each `i`.
///
/// F-12: Uses SIMD dot product per row instead of scalar iterator chain.
/// At embedding dimensions such as 768 this beats the scalar sum it replaced.
#[must_use]
pub(crate) fn apply_rotation_flat(rotation: &[f32], vector: &[f32], dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|i| {
            let row_start = i * dim;
            crate::simd_native::dot_product_native(&rotation[row_start..row_start + dim], vector)
        })
        .collect()
}

impl RaBitQIndex {
    /// The norm of `vector` once centered, and its rotated direction. `None`
    /// at the centroid, which has no direction.
    fn rotate(&self, vector: &[f32]) -> Option<(f32, Vec<f32>)> {
        let mut centered: Vec<f32> = vector
            .iter()
            .zip(&self.centroid)
            .map(|(v, c)| v - c)
            .collect();
        let norm = centered.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < f32::EPSILON {
            return None;
        }
        for x in &mut centered {
            *x /= norm;
        }
        let rotated = apply_rotation_flat(&self.rotation, &centered, self.dimension);
        Some((norm, rotated))
    }

    /// Makes `query` ready to be compared with codes, or `None` at the
    /// centroid.
    pub(crate) fn prepare_query(&self, query: &[f32]) -> Option<PreparedQuery> {
        let (norm, rotated) = self.rotate(query)?;
        Some(PreparedQuery::new(norm, &rotated))
    }

    /// The inner product of `vector`, once centered, with the centroid.
    #[cfg(feature = "persistence")]
    pub(crate) fn lean(&self, vector: &[f32]) -> f32 {
        vector
            .iter()
            .zip(&self.centroid)
            .map(|(v, c)| (v - c) * c)
            .sum()
    }

    /// Encode a vector into a [`RaBitQVector`].
    ///
    /// Steps:
    /// 1. Center the vector (subtract centroid).
    /// 2. Compute the L2 norm of the centered vector.
    /// 3. Normalize (handle zero-norm gracefully).
    /// 4. Apply rotation matrix.
    /// 5. Extract sign bits into u64 words.
    /// 6. Compute correction factors.
    ///
    /// # Errors
    ///
    /// Returns `Error::InvalidQuantizerConfig` if vector dimension mismatches.
    pub fn encode(&self, vector: &[f32]) -> Result<RaBitQVector, Error> {
        if vector.len() != self.dimension {
            return Err(Error::InvalidQuantizerConfig(format!(
                "RaBitQ encode: expected dimension {}, got {}",
                self.dimension,
                vector.len()
            )));
        }

        let Some((norm, rotated)) = self.rotate(vector) else {
            return Ok(RaBitQVector {
                bits: vec![0u64; self.dimension.div_ceil(64)],
                correction: RaBitQCorrection {
                    vector_norm: 0.0,
                    quantization_ip: 1.0,
                },
            });
        };

        // A bit stands for ±1/√D by the sign of its coordinate, so its product
        // with the coordinate is the absolute value over √D.
        #[allow(clippy::cast_precision_loss)]
        let root = (self.dimension as f32).sqrt();
        Ok(RaBitQVector {
            bits: signs_to_bits(&rotated, self.dimension),
            correction: RaBitQCorrection {
                vector_norm: norm,
                quantization_ip: rotated.iter().map(|v| v.abs()).sum::<f32>() / root,
            },
        })
    }

    /// Estimate the L2 distance between a raw query vector and an encoded vector.
    ///
    /// The estimate is unbiased, and its error shrinks as the root of the
    /// dimension grows.
    #[must_use]
    pub fn distance(&self, query: &[f32], encoded: &RaBitQVector) -> f32 {
        let Some(pq) = self.prepare_query(query) else {
            // Query is at centroid; distance = norm of encoded vector
            return encoded.correction.vector_norm;
        };
        pq.distance(&encoded.bits, encoded.correction)
    }

    /// Batch distance: process query once, then iterate over encoded vectors.
    ///
    /// Amortizes query preprocessing (centering, normalization, rotation, rounding).
    #[must_use]
    pub fn batch_distance(&self, query: &[f32], encoded: &[RaBitQVector]) -> Vec<f32> {
        let Some(pq) = self.prepare_query(query) else {
            return encoded.iter().map(|e| e.correction.vector_norm).collect();
        };

        encoded
            .iter()
            .map(|ev| pq.distance(&ev.bits, ev.correction))
            .collect()
    }
}

/// Training and persistence methods (require `persistence` feature for rayon).
#[cfg(feature = "persistence")]
impl RaBitQIndex {
    /// Train a `RaBitQ` index from a set of vectors.
    ///
    /// Computes dataset centroid and generates a random orthogonal rotation
    /// matrix via modified Gram-Schmidt orthogonalization of a random matrix.
    ///
    /// # Errors
    ///
    /// Returns `Error::InvalidQuantizerConfig` if:
    /// - `vectors` is empty
    /// - vectors have inconsistent dimensions
    /// - vector dimension is 0
    pub fn train(vectors: &[Vec<f32>], seed: u64) -> Result<Self, Error> {
        if vectors.is_empty() {
            return Err(Error::InvalidQuantizerConfig(
                "cannot train RaBitQ with empty dataset".into(),
            ));
        }

        let dimension = vectors[0].len();
        if dimension == 0 {
            return Err(Error::InvalidQuantizerConfig(
                "vectors must have non-zero dimension".into(),
            ));
        }
        if !vectors.iter().all(|v| v.len() == dimension) {
            return Err(Error::InvalidQuantizerConfig(
                "all vectors must share the same dimension".into(),
            ));
        }

        // Compute centroid (element-wise mean)
        let mut centroid = vec![0.0f32; dimension];
        for v in vectors {
            for (ci, &vi) in centroid.iter_mut().zip(v.iter()) {
                *ci += vi;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let inv_n = 1.0 / vectors.len() as f32;
        for x in &mut centroid {
            *x *= inv_n;
        }

        // Generate random orthogonal matrix via modified Gram-Schmidt
        let rotation = generate_orthogonal_matrix(dimension, seed);

        Ok(Self {
            rotation,
            centroid,
            dimension,
        })
    }

    /// Save `RaBitQ` index to `<dir>/rabitq.idx` using postcard with atomic write.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if serialization or file I/O fails.
    pub fn save(&self, dir: &std::path::Path) -> Result<(), Error> {
        let data = postcard::to_allocvec(self).map_err(|e| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("failed to serialize RaBitQ index: {e}"),
            ))
        })?;
        let final_path = dir.join("rabitq.idx");
        atomic_write(&final_path, &data).map_err(|e| {
            Error::Io(std::io::Error::new(
                e.kind(),
                format!("failed to write RaBitQ index: {e}"),
            ))
        })
    }

    /// Load `RaBitQ` index from `<dir>/rabitq.idx`. Returns `None` if file doesn't exist.
    ///
    /// The decoded index is validated (`validate_loaded`) so a corrupt
    /// rotation/centroid is rejected here rather than producing out-of-bounds
    /// indexing in `apply_rotation_flat` during search.
    ///
    /// # Errors
    ///
    /// Returns `Error::Io` if deserialization or file I/O fails, or
    /// `Error::IndexCorrupted` if the file exceeds the size cap or the decoded
    /// rotation/centroid lengths are inconsistent with `dimension`.
    pub fn load(dir: &std::path::Path) -> Result<Option<Self>, Error> {
        let path = dir.join("rabitq.idx");
        let Some(file_len) = crate::storage::presence::len_of(&path)? else {
            return Ok(None);
        };
        if file_len > MAX_RABITQ_INDEX_BYTES {
            return Err(Error::IndexCorrupted(format!(
                "RaBitQ index file is {file_len} bytes, exceeds cap {MAX_RABITQ_INDEX_BYTES}"
            )));
        }
        let data = std::fs::read(&path)?;
        let index: Self = postcard::from_bytes(&data).map_err(|e| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("failed to deserialize RaBitQ index: {e}"),
            ))
        })?;
        index.validate_loaded()?;
        Ok(Some(index))
    }

    /// Validate a deserialized index's structural invariants.
    ///
    /// # Errors
    ///
    /// Returns `Error::IndexCorrupted` if `dimension` is zero, the centroid
    /// length is not `dimension`, or the rotation length is not `dimension^2`.
    fn validate_loaded(&self) -> Result<(), Error> {
        if self.dimension == 0 {
            return Err(Error::IndexCorrupted(
                "RaBitQ index has zero dimension".into(),
            ));
        }
        if self.centroid.len() != self.dimension {
            return Err(Error::IndexCorrupted(format!(
                "RaBitQ centroid has {} elements, expected dimension {}",
                self.centroid.len(),
                self.dimension
            )));
        }
        super::validate_rotation_len(self.rotation.len(), self.dimension, "RaBitQ")?;
        Ok(())
    }
}

/// Maximum accepted size of a persisted `RaBitQ` index file.
///
/// The index stores a `dimension^2` rotation matrix plus a `dimension`
/// centroid. For the documented stability ceiling (`dimension <= 2048`) the
/// rotation is `2048^2` f32 ≈ 16 MiB; the 256 MiB cap rejects hostile files
/// before they trigger a huge allocation. (Addresses the alloc-cap concern of
/// #897.)
#[cfg(feature = "persistence")]
const MAX_RABITQ_INDEX_BYTES: u64 = 256 * 1024 * 1024;

/// Generate a random orthogonal matrix using modified Gram-Schmidt.
///
/// Creates a D x D random matrix from a seeded RNG, then orthogonalizes it
/// using modified Gram-Schmidt (numerically stable for D <= 2048).
/// Returns the matrix flattened in row-major order.
///
/// # Complexity
///
/// Time complexity: O(d³) for Modified Gram-Schmidt on a d×d matrix.
/// For d=1024 this is ~10⁹ f64 operations. Only called during training.
///
/// # Numerical stability
///
/// MGS produces near-orthogonal matrices for D up to ~1024 at f32 precision.
/// For D > 1024, accumulated rounding errors can make the result noticeably
/// non-orthogonal (‖Rᵀ R − I‖_F may exceed 1e-3). If higher-dimensional
/// rotations are required, consider Householder QR or double-precision MGS.
#[cfg(feature = "persistence")]
fn generate_orthogonal_matrix(dim: usize, seed: u64) -> Vec<f32> {
    use rand::{RngExt, SeedableRng};

    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);

    // Generate random D x D matrix (column-major for easier Gram-Schmidt)
    // columns[j][i] = element at row i, column j
    let mut columns: Vec<Vec<f32>> = (0..dim)
        .map(|_| (0..dim).map(|_| rng.random::<f32>() * 2.0 - 1.0).collect())
        .collect();

    // Modified Gram-Schmidt orthogonalization
    for j in 0..dim {
        // Normalize column j
        let norm: f32 = columns[j].iter().map(|&x| x * x).sum::<f32>().sqrt();
        if norm > f32::EPSILON {
            for x in &mut columns[j] {
                *x /= norm;
            }
        }

        // Subtract projection of remaining columns onto column j
        for k in (j + 1)..dim {
            let dot: f32 = columns[j]
                .iter()
                .zip(columns[k].iter())
                .map(|(&a, &b)| a * b)
                .sum();
            let proj: Vec<f32> = columns[j].iter().map(|&x| dot * x).collect();
            for (ck, p) in columns[k].iter_mut().zip(proj.iter()) {
                *ck -= p;
            }
        }
    }

    // Convert column-major to row-major flattened format
    let mut rotation = vec![0.0f32; dim * dim];
    for i in 0..dim {
        for j in 0..dim {
            rotation[i * dim + j] = columns[j][i];
        }
    }

    rotation
}

#[cfg(test)]
#[path = "rabitq_tests.rs"]
mod tests;
