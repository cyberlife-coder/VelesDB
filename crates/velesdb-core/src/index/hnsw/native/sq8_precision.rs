//! SQ8-Precision HNSW Search
//!
//! Uses int8 scalar-quantized distances (4x bandwidth reduction) for graph
//! traversal and float32 exact distances for final re-ranking, per the VSAG
//! dual-precision architecture (arXiv:2503.17911). The concurrent state
//! machine and the traversal loop live in the codec-generic
//! [`QuantizedPrecisionHnsw`]; this module supplies the SQ8 codec
//! (a range per dimension, contiguous u8 store, integer L2 distance).
//!
//! # Metric support
//!
//! The traversal distance is the squared L2 distance from the query to what the
//! codes of a row stand for, so the backend engages only where that ordering
//! matches the metric's nearest-neighbor ordering:
//!
//! - **Euclidean**: int8 L2 approximates f32 L2 directly.
//! - **Cosine**: the engine stores unit-norm vectors and the query is
//!   normalized as well, and on unit vectors
//!   `||q - v||^2 = 2 - 2*cos(q, v)` — monotone in cosine similarity.
//!
//! For every other metric (`DotProduct` ordering depends on unnormalized
//! magnitudes; `Hamming`/`Jaccard` compare component equality that
//! quantization does not preserve) the backend stays a plain f32
//! pass-through: no training, no encoded store, exact search.

use super::distance::DistanceEngine;
use super::layer::NodeId;
use super::quantization::{QuantizedVectorStore, ScalarQuantizer};
use super::quantized_precision::{QuantizedPrecisionHnsw, TraversalCodec};
use super::sq8_training::retrained_on;
use super::sq8_units::Sq8Query;
use crate::error::{Error, Result};
use crate::DistanceMetric;
use std::sync::Arc;

/// Configuration for SQ8-precision search.
#[derive(Debug, Clone)]
pub struct Sq8PrecisionConfig {
    /// A search ranks at least `k` times this many of the rows it found by their
    /// vectors, and more while the codes leave some in doubt (default: 4).
    pub oversampling_ratio: usize,
    /// Minimum index size to activate int8 traversal (default: 10000).
    ///
    /// Smaller indexes fall back to f32-only search because exact distances
    /// are already cache-resident at low vector counts.
    pub min_index_size: usize,
}

impl Default for Sq8PrecisionConfig {
    fn default() -> Self {
        Self {
            oversampling_ratio: Sq8Codec::DEFAULT_OVERSAMPLING,
            min_index_size: Sq8Codec::DEFAULT_MIN_INDEX_SIZE,
        }
    }
}

/// SQ8 traversal codec: one u8 per dimension, counted from the start of the range of
/// the dimension by a scale of its own.
///
/// The distance is counted in whole numbers, each step for what it is worth. The
/// query keeps a finer value than a code: only the row is rounded to one. What the
/// codes leave in doubt is settled by the f32 vectors (the recall@10 >=
/// 0.95 contract is pinned on the default configuration).
pub struct Sq8Codec;

impl TraversalCodec for Sq8Codec {
    type Quantizer = ScalarQuantizer;
    type Store = QuantizedVectorStore;
    /// The query counted in the unit of the codes.
    type Prepared = Sq8Query;
    /// Squared L2 in squared units: exact integer, `Ord` for free.
    type Dist = u64;

    const MAX_DIST: u64 = u64::MAX;
    const DEFAULT_OVERSAMPLING: usize = 4;
    const DEFAULT_MIN_INDEX_SIZE: usize = 10_000;
    /// SQ8 traversal compares the query with what the codes stand for, so both
    /// sides must come from the prepared (stored) form — for cosine engines that is the unit-normalized
    /// vector, which is also what the quantizer trains on.
    const ENCODES_PREPARED: bool = true;

    fn supports_metric(metric: DistanceMetric) -> bool {
        // See the module docs: int8 L2 ordering is sound for Euclidean, and
        // for Cosine via the unit-norm identity ||q - v||^2 = 2 - 2*cos.
        matches!(metric, DistanceMetric::Euclidean | DistanceMetric::Cosine)
    }

    fn can_train() -> bool {
        // The range of each dimension needs no external dependency.
        true
    }

    fn train(samples: &[Vec<f32>]) -> Result<Self::Quantizer> {
        ScalarQuantizer::train(&slices(samples))
    }

    fn retrained(
        quantizer: &Self::Quantizer,
        samples: &[Vec<f32>],
    ) -> Result<Option<Self::Quantizer>> {
        retrained_on(&slices(samples), quantizer)
    }

    fn new_store(
        quantizer: &Arc<Self::Quantizer>,
        _dimension: usize,
        capacity: usize,
    ) -> Self::Store {
        QuantizedVectorStore::new(Arc::clone(quantizer), capacity)
    }

    fn encode_push(
        quantizer: &Self::Quantizer,
        vector: &[f32],
        store: &mut Self::Store,
    ) -> Result<()> {
        // The store codes through its own reference to the quantizer.
        if vector.len() != quantizer.dimension {
            return Err(Error::DimensionMismatch {
                expected: quantizer.dimension,
                actual: vector.len(),
            });
        }
        store.push(vector);
        Ok(())
    }

    fn prepare(
        _quantizer: &Self::Quantizer,
        store: &Self::Store,
        _raw: &[f32],
        prepared: &[f32],
    ) -> Option<Self::Prepared> {
        store.query(prepared)
    }

    fn distance(
        _quantizer: &Self::Quantizer,
        store: &Self::Store,
        prepared: &Self::Prepared,
        node: NodeId,
    ) -> Option<Self::Dist> {
        store.distance(prepared, node)
    }

    fn best_score(
        query: &Self::Prepared,
        metric: DistanceMetric,
        distance: Self::Dist,
    ) -> Option<f32> {
        query.best_score(metric, distance)
    }

    fn measures(query: &Self::Prepared, metric: DistanceMetric, score: f32) -> bool {
        query.measures(metric, score)
    }
}

fn slices(rows: &[Vec<f32>]) -> Vec<&[f32]> {
    rows.iter().map(Vec::as_slice).collect()
}

/// SQ8-precision HNSW index with int8 traversal and float32 re-ranking.
pub type Sq8PrecisionHnsw<D> = QuantizedPrecisionHnsw<D, Sq8Codec>;

impl<D: DistanceEngine> Sq8PrecisionHnsw<D> {
    /// Searches with an explicit [`Sq8PrecisionConfig`].
    ///
    /// Falls back to exact f32 search when the metric is unsupported, the
    /// quantizer is untrained, or the index holds fewer than
    /// `config.min_index_size` vectors.
    #[must_use]
    pub fn search_with_config(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
        config: &Sq8PrecisionConfig,
    ) -> Vec<(NodeId, f32)> {
        self.search_bounded(
            query,
            k,
            ef_search,
            config.oversampling_ratio,
            config.min_index_size,
        )
    }

    /// Installs a pre-trained SQ8 quantizer (e.g. loaded from `sq8.idx` or
    /// trained by `TRAIN QUANTIZER`) and re-encodes every vector currently
    /// in the graph — see
    /// [`QuantizedPrecisionHnsw::install_trained_quantizer`] for the cost
    /// and locking contract. Returns `false` without installing on
    /// unsupported metrics.
    ///
    /// # Errors
    ///
    /// Returns an error if encoding any stored vector fails.
    pub fn install_trained_sq8(&self, quantizer: Arc<ScalarQuantizer>) -> Result<bool> {
        self.install_trained_quantizer(quantizer)
    }
}
