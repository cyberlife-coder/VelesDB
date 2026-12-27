//! HNSW index parameters and search quality profiles.
//!
//! This module contains configuration types for tuning HNSW index
//! performance and search quality.

use crate::quantization::StorageMode;
use serde::{Deserialize, Serialize};

// Moved to `crate::search_quality` so it exists without `persistence`;
// re-exported so `index::hnsw::params::SearchQuality` keeps resolving.
pub use crate::search_quality::SearchQuality;

/// The `alpha` of parameters that name none, those saved before the field
/// included.
const fn default_alpha() -> f32 {
    super::native::DEFAULT_ALPHA
}

/// HNSW index parameters for tuning performance and recall.
///
/// Use [`HnswParams::auto`] for automatic tuning based on vector dimension,
/// or create custom parameters for specific workloads.
///
/// # Alpha
///
/// `alpha` widens the rule that chooses a node's links: a candidate is left
/// out when a link kept before it is nearer to it than the node is, by more
/// than this factor. At 1.0, the default, that is HNSW's own rule; a larger
/// value keeps more links.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HnswParams {
    /// Number of bi-directional links per node (M parameter).
    /// Higher = better recall, more memory, slower insert.
    pub max_connections: usize,
    /// Size of dynamic candidate list during construction.
    /// Higher = better recall, slower indexing.
    pub ef_construction: usize,
    /// Initial capacity (grows automatically if exceeded).
    pub max_elements: usize,
    /// Vector storage mode (Full, SQ8, Binary, PQ, or `RaBitQ`).
    ///
    /// `RaBitQ` selects the binary-traversal HNSW backend (32x bandwidth
    /// reduction during graph traversal, f32 re-ranking), persisted and
    /// restored across reopens. PQ enables the ADC rescore path once a
    /// codebook is trained (`TRAIN QUANTIZER`). SQ8/Binary currently keep
    /// quantized representations as an **additional** cache that no
    /// production search path reads — selecting them adds memory rather
    /// than reducing it; the 4x-reduction figure applies only to a backend
    /// that stores quantized vectors *instead of* f32.
    #[serde(default)]
    pub storage_mode: StorageMode,
    /// How far a candidate may be past the links kept before it and still be
    /// kept (default: 1.0, HNSW's rule). See the type's `Alpha` section.
    #[serde(default = "default_alpha")]
    pub alpha: f32,
}

// Eq is sound because `alpha` is finite in every supported path: the preset
// constructors and `default_alpha()` produce 1.0, JSON deserialization cannot
// carry NaN/Inf, and any `alpha` arriving from untrusted public input
// (REST/Python/Tauri) is rejected by [`HnswParams::validate`] before the params
// reach the engine. Embedders that build the struct directly via its public
// fields are responsible for passing a finite value, as with any `pub` float.
impl Eq for HnswParams {}

impl Default for HnswParams {
    fn default() -> Self {
        Self::auto(768)
    }
}

/// The most node slots an index reserves before its first insert.
///
/// `max_elements` is a capacity hint: the base layer and the id mappings
/// grow past it as nodes arrive. They used to be reserved at `max_elements`
/// up front, so a caller's huge value (REST `hnsw_max_elements`, Python
/// `HnswOptions.max_elements`) reserved slots it would never fill, and
/// `usize::MAX` overflowed the capacity and aborted the process. The cap
/// covers every preset (`for_dataset_size` asks for at most 1 500 000), so
/// an index sized by one still starts fully reserved.
pub(crate) const MAX_PRESIZED_ELEMENTS: usize = 2_000_000;

/// The node slots an index reserves up front for `max_elements`.
pub(crate) fn presized_elements(max_elements: usize) -> usize {
    max_elements.min(MAX_PRESIZED_ELEMENTS)
}

impl HnswParams {
    /// Creates optimized parameters based on vector dimension.
    ///
    /// These defaults are tuned for datasets up to 100K vectors with high recall targets.
    /// For larger datasets, use [`HnswParams::for_dataset_size`].
    #[must_use]
    pub fn auto(dimension: usize) -> Self {
        match dimension {
            0..=256 => Self {
                max_connections: 24,
                ef_construction: 300,
                max_elements: 100_000,
                storage_mode: StorageMode::Full,
                alpha: default_alpha(),
            },
            // 257+ dimensions: aggressive params targeting high recall
            _ => Self {
                max_connections: 32,
                ef_construction: 400,
                max_elements: 100_000,
                storage_mode: StorageMode::Full,
                alpha: default_alpha(),
            },
        }
    }

    /// Builds creation-time parameters for `dimension`, applying the
    /// configured [`[hnsw]`](crate::config::HnswConfig) section on top of
    /// [`HnswParams::auto`].
    ///
    /// This is the **single mapping point** between the `[hnsw]` TOML table
    /// and the engine, the same role `RuntimeLimits::from_config` plays for
    /// `[limits]`, so the field correspondence cannot drift across the
    /// creation paths that consult it.
    ///
    /// A section field left `None` leaves the auto-tuned value untouched —
    /// a default [`HnswConfig`](crate::config::HnswConfig) therefore produces
    /// exactly `HnswParams::auto(dimension)`, byte for byte. Wiring the
    /// section is a no-op for anyone who did not set it.
    ///
    /// `hnsw.max_layers` has no counterpart here: the HNSW layer count is
    /// drawn per node by the level generator and no engine path caps it, so
    /// the knob stays inert and [`VelesConfig::validate`] keeps warning about
    /// it (issue #2087).
    ///
    /// `storage_mode` is deliberately not sourced from config either: it is a
    /// per-collection property, and every constructor overwrites this field
    /// with the collection's own storage mode (see
    /// `Collection::build_hnsw_index`).
    ///
    /// [`VelesConfig::validate`]: crate::config::VelesConfig::validate
    #[must_use]
    pub fn from_config(dimension: usize, hnsw: &crate::config::HnswConfig) -> Self {
        let mut params = Self::auto(dimension);
        if let Some(m) = hnsw.m {
            params.max_connections = m;
        }
        if let Some(ef) = hnsw.ef_construction {
            params.ef_construction = ef;
        }
        params
    }

    /// Creates parameters optimized for a specific dataset size.
    ///
    /// Targets high recall up to 1M vectors under benchmark-calibrated settings.
    ///
    /// # Parameters by Scale
    ///
    /// | Dataset Size | M | `ef_construction` | Target Recall |
    /// |--------------|---|-------------------|---------------|
    /// | ≤10K | 32 | 200 | ≥98% |
    /// | ≤100K | 64 | 800 | ≥95% |
    /// | ≤500K | 96 | 1200 | ≥95% |
    /// | ≤1M | 128 | 1600 | ≥95% |
    #[must_use]
    pub fn for_dataset_size(dimension: usize, expected_vectors: usize) -> Self {
        let (m_low, ef_low, m_high, ef_high, max_elems) = match expected_vectors {
            0..=10_000 => (24, 200, 32, 400, 20_000),
            10_001..=100_000 => (64, 800, 128, 1600, 150_000),
            100_001..=500_000 => (96, 1200, 128, 2000, 750_000),
            _ => (64, 800, 128, 1600, 1_500_000),
        };
        let (m, ef) = if dimension <= 256 {
            (m_low, ef_low)
        } else {
            (m_high, ef_high)
        };
        Self {
            max_connections: m,
            ef_construction: ef,
            max_elements: max_elems,
            storage_mode: StorageMode::Full,
            alpha: default_alpha(),
        }
    }

    /// Creates parameters optimized for large datasets (100K+ vectors).
    ///
    /// Higher M and `ef_construction` ensure good recall at scale.
    /// For 1M+ vectors, use [`HnswParams::for_dataset_size`] instead.
    #[must_use]
    pub fn large_dataset(dimension: usize) -> Self {
        Self::for_dataset_size(dimension, 500_000)
    }

    /// Creates parameters for 1 million vectors with high-recall target settings.
    ///
    /// Based on `OpenSearch` 2025 research: M=128, `ef_construction`=1600.
    #[must_use]
    pub fn million_scale(dimension: usize) -> Self {
        Self::for_dataset_size(dimension, 1_000_000)
    }

    /// Creates fast parameters optimized for insertion speed.
    /// Lower recall but faster indexing. Best for small datasets (<10K).
    #[must_use]
    pub fn fast() -> Self {
        Self {
            max_connections: 16,
            ef_construction: 150,
            max_elements: 100_000,
            storage_mode: StorageMode::Full,
            alpha: default_alpha(),
        }
    }

    /// Creates turbo parameters for maximum insert throughput.
    ///
    /// **Goal**: faster inserts than `auto` params (measured in `docs/BENCHMARKS.md`)
    ///
    /// # Trade-offs
    ///
    /// - **Recall**: lower than with standard params (not measured)
    /// - **Best for**: Bulk loading, development, benchmarking
    /// - **Not recommended for**: Production search workloads
    ///
    /// # Parameters
    ///
    /// - `M = 12`: Minimal connections for fast graph construction
    /// - `ef_construction = 100`: Low expansion factor
    ///
    /// After bulk loading, consider rebuilding with higher params for production.
    #[must_use]
    pub fn turbo() -> Self {
        Self {
            max_connections: 12,
            ef_construction: 100,
            max_elements: 100_000,
            storage_mode: StorageMode::Full,
            alpha: default_alpha(),
        }
    }

    /// Creates parameters optimized for high recall.
    #[must_use]
    pub fn high_recall(dimension: usize) -> Self {
        let base = Self::auto(dimension);
        Self {
            max_connections: base.max_connections + 8,
            ef_construction: base.ef_construction + 200,
            ..base
        }
    }

    /// Creates parameters optimized for maximum recall.
    #[must_use]
    pub fn max_recall(dimension: usize) -> Self {
        match dimension {
            0..=256 => Self {
                max_connections: 32,
                ef_construction: 500,
                max_elements: 100_000,
                storage_mode: StorageMode::Full,
                alpha: default_alpha(),
            },
            257..=768 => Self {
                max_connections: 48,
                ef_construction: 800,
                max_elements: 100_000,
                storage_mode: StorageMode::Full,
                alpha: default_alpha(),
            },
            _ => Self {
                max_connections: 64,
                ef_construction: 1000,
                max_elements: 100_000,
                storage_mode: StorageMode::Full,
                alpha: default_alpha(),
            },
        }
    }

    /// Creates parameters optimized for fast indexing.
    #[must_use]
    pub fn fast_indexing(dimension: usize) -> Self {
        let base = Self::auto(dimension);
        Self {
            max_connections: (base.max_connections / 2).max(8),
            ef_construction: base.ef_construction / 2,
            ..base
        }
    }

    /// Creates custom parameters with the default alpha.
    #[must_use]
    pub const fn custom(
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
    ) -> Self {
        Self {
            max_connections,
            ef_construction,
            max_elements,
            storage_mode: StorageMode::Full,
            alpha: default_alpha(),
        }
    }

    /// Creates parameters with SQ8 quantization for 4x memory reduction.
    ///
    /// # Memory Savings
    ///
    /// | Dimension | Full (f32) | SQ8 (u8) | Memory reduction |
    /// |-----------|------------|----------|----------|
    /// | 768 | 3 KB | 776 B | 4x |
    /// | 1536 | 6 KB | 1.5 KB | 4x |
    #[must_use]
    pub fn with_sq8(dimension: usize) -> Self {
        let mut params = Self::auto(dimension);
        params.storage_mode = StorageMode::SQ8;
        params
    }

    /// Creates parameters with binary quantization for 32x memory reduction.
    /// Best for edge/IoT devices with limited RAM.
    #[must_use]
    pub fn with_binary(dimension: usize) -> Self {
        let mut params = Self::auto(dimension);
        params.storage_mode = StorageMode::Binary;
        params
    }

    /// Returns a copy of these parameters with a custom alpha value.
    ///
    /// `1.0`, the default, is HNSW's rule; a larger value keeps more links
    /// per node, which costs insert time.
    ///
    /// # Example
    ///
    /// ```
    /// use velesdb_core::HnswParams;
    ///
    /// let params = HnswParams::auto(768).with_alpha(1.2);
    /// assert!((params.alpha - 1.2).abs() < f32::EPSILON);
    /// ```
    #[must_use]
    pub const fn with_alpha(self, alpha: f32) -> Self {
        Self { alpha, ..self }
    }

    /// Validates parameters that can originate from untrusted public input
    /// (REST, Python, Tauri) before they reach the engine.
    ///
    /// `alpha` must be finite and at least `1.0`: below it, a node would drop
    /// links nothing stands for, and a `NaN` would break [`Eq`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::Config`] when `alpha` is out of range.
    pub fn validate(&self) -> crate::error::Result<()> {
        if !self.alpha.is_finite() || self.alpha < 1.0 {
            return Err(crate::error::Error::Config(format!(
                "hnsw alpha must be finite and >= 1.0 (VAMANA range), got {}",
                self.alpha
            )));
        }
        Ok(())
    }
}
