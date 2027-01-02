//! Mobile types and enums module (EPIC-061/US-005 refactoring).
//!
//! Extracted from lib.rs to improve modularity.

use std::collections::HashMap;

use velesdb_core::DistanceMetric as CoreDistanceMetric;
use velesdb_core::FusionStrategy as CoreFusionStrategy;

// ============================================================================
// Error Types
// ============================================================================

/// Errors that can occur when using VelesDB on mobile.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum VelesError {
    /// Database operation failed.
    ///
    /// `code` carries the canonical core taxonomy code (e.g. `"VELES-006"`)
    /// when the error originated in `velesdb-core`, or an empty string for
    /// binding-level failures (JSON parsing, runtime setup) that have no core
    /// code. `recoverable` mirrors core's [`velesdb_core::Error::is_recoverable`].
    #[error("[{code}] Database error: {message}")]
    Database {
        message: String,
        code: String,
        recoverable: bool,
    },

    /// Collection operation failed: the collection is missing, already
    /// exists, or is not of the kind the call needs.
    ///
    /// `code` and `recoverable` are core's for the condition, as on
    /// `Database`: `"VELES-002"` for a missing collection or one of the wrong
    /// kind, `"VELES-001"` for a duplicate.
    #[error("[{code}] Collection error: {message}")]
    Collection {
        message: String,
        code: String,
        recoverable: bool,
    },

    /// Vector dimension mismatch. `code` is core's `"VELES-004"` and
    /// `recoverable` core's answer for it.
    #[error("[{code}] Dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch {
        expected: u32,
        actual: u32,
        code: String,
        recoverable: bool,
    },
}

impl VelesError {
    /// Constructs a binding-level `Database` error with no core taxonomy code.
    ///
    /// Use for failures that originate in the mobile binding itself (JSON
    /// parsing, runtime creation, configuration) rather than in `velesdb-core`.
    /// Binding-level errors are treated as recoverable.
    #[must_use]
    pub fn database(message: String) -> Self {
        VelesError::Database {
            message,
            code: String::new(),
            recoverable: true,
        }
    }

    /// A collection that exists but is not of the kind the call needs.
    ///
    /// Coded as core codes the same condition: its own graph lookup
    /// (`resolve_graph_collection`) and the server's vector lookup
    /// (`get_vector_collection_or_404`) answer `VELES-002` for a collection
    /// that is not of the kind asked, so the code and recoverability are read
    /// from that core variant rather than copied; the kind is in the message.
    #[must_use]
    pub(crate) fn wrong_collection_kind(name: &str, message: String) -> Self {
        let core = velesdb_core::Error::CollectionNotFound(name.to_string());
        VelesError::Collection {
            message,
            code: core.code().to_string(),
            recoverable: core.is_recoverable(),
        }
    }

    /// Maps a core error through [`From`], keeping core's code and
    /// recoverability, and prefixes `context` to a `Database` message so the
    /// caller still sees which call failed.
    #[must_use]
    pub(crate) fn from_core(context: &str, err: velesdb_core::Error) -> Self {
        match Self::from(err) {
            VelesError::Database {
                message,
                code,
                recoverable,
            } => VelesError::Database {
                message: format!("{context}: {message}"),
                code,
                recoverable,
            },
            typed => typed,
        }
    }
}

impl From<velesdb_core::Error> for VelesError {
    fn from(err: velesdb_core::Error) -> Self {
        let code = err.code().to_string();
        let recoverable = err.is_recoverable();
        match err {
            velesdb_core::Error::DimensionMismatch { expected, actual } =>
            {
                #[allow(clippy::cast_possible_truncation)]
                VelesError::DimensionMismatch {
                    expected: expected as u32,
                    actual: actual as u32,
                    code,
                    recoverable,
                }
            }
            velesdb_core::Error::CollectionNotFound(name) => VelesError::Collection {
                message: format!("Collection not found: {name}"),
                code,
                recoverable,
            },
            velesdb_core::Error::CollectionExists(name) => VelesError::Collection {
                message: format!("Collection already exists: {name}"),
                code,
                recoverable,
            },
            other => VelesError::Database {
                message: other.to_string(),
                code,
                recoverable,
            },
        }
    }
}

// ============================================================================
// Enums
// ============================================================================

/// Distance metric for vector similarity.
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum DistanceMetric {
    /// Cosine similarity (1 - cosine_distance). Higher is more similar.
    Cosine,
    /// Euclidean (L2) distance. Lower is more similar.
    Euclidean,
    /// Dot product. Higher is more similar (for normalized vectors).
    DotProduct,
    /// Hamming distance for binary vectors. Lower is more similar.
    Hamming,
    /// Jaccard similarity for set-like vectors. Higher is more similar.
    Jaccard,
}

impl From<DistanceMetric> for CoreDistanceMetric {
    fn from(metric: DistanceMetric) -> Self {
        match metric {
            DistanceMetric::Cosine => CoreDistanceMetric::Cosine,
            DistanceMetric::Euclidean => CoreDistanceMetric::Euclidean,
            DistanceMetric::DotProduct => CoreDistanceMetric::DotProduct,
            DistanceMetric::Hamming => CoreDistanceMetric::Hamming,
            DistanceMetric::Jaccard => CoreDistanceMetric::Jaccard,
        }
    }
}

/// Storage mode for vector quantization (IoT/Edge optimization).
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum StorageMode {
    /// Full f32 precision (4 bytes/dimension). Best recall.
    Full,
    /// SQ8: 8-bit scalar quantization (1 byte/dimension). 4x compression, small recall loss.
    Sq8,
    /// Binary: 1-bit quantization (1 bit/dimension). 32x compression, larger recall loss.
    Binary,
    /// Product Quantization (PQ): lossy compression, `2 × dim / m` smaller than f32 for m subspaces (dim/4 at m = 8).
    ProductQuantization,
    /// `RaBitQ`: 1-bit with rotation + scalar correction. 32x compression, small recall loss.
    Rabitq,
}

impl From<StorageMode> for velesdb_core::StorageMode {
    fn from(mode: StorageMode) -> Self {
        match mode {
            StorageMode::Full => velesdb_core::StorageMode::Full,
            StorageMode::Sq8 => velesdb_core::StorageMode::SQ8,
            StorageMode::Binary => velesdb_core::StorageMode::Binary,
            StorageMode::ProductQuantization => velesdb_core::StorageMode::ProductQuantization,
            StorageMode::Rabitq => velesdb_core::StorageMode::RaBitQ,
        }
    }
}

/// Search quality profile controlling the recall/latency tradeoff.
///
/// Maps to core [`velesdb_core::SearchQuality`]. In HNSW-backed collections,
/// this controls the `ef_search` parameter. Higher quality means better recall
/// at the cost of increased latency.
#[derive(Debug, Clone, Default, uniffi::Enum)]
pub enum SearchQuality {
    /// Fast search (`ef_search=96`): 97.4% recall@10 in the core's
    /// `recall_benchmark` (10K random 128-D points), lowest latency.
    Fast,
    /// Balanced search (`ef_search=160`): 99.8% recall@10 in the core's
    /// `recall_benchmark`, production default.
    #[default]
    Balanced,
    /// Accurate search (`ef_search=512`): 100% recall@10 in the core's
    /// `recall_benchmark`, 0.98 on SIFT1M's 1M.
    Accurate,
    /// Exhaustive scan: every vector scored — the exact top-k under the index's
    /// own distance, ties aside — at O(n).
    /// It does not run at `ef_search=4096`; a collection larger than
    /// `limits.max_perfect_mode_vectors` refuses it with a guard-rail error.
    Perfect,
    /// Custom `ef_search` value for fine-grained control.
    Custom {
        /// The `ef_search` expansion factor.
        ef: u32,
    },
    /// Adaptive two-phase search that starts low and doubles if needed.
    Adaptive {
        /// Minimum `ef_search` (starting point).
        min_ef: u32,
        /// Maximum `ef_search` (cap).
        max_ef: u32,
    },
    /// Auto-tuned adaptive search based on collection statistics.
    AutoTune,
}

impl TryFrom<SearchQuality> for velesdb_core::SearchQuality {
    type Error = VelesError;

    /// Fallible: checked by core's
    /// [`velesdb_core::api_types::validate_search_quality`], the rules its
    /// `custom:` / `adaptive:` parser applies — every ef in the `ef_search`
    /// range, so a Swift/Kotlin caller cannot reach the HNSW traversal with
    /// an unbounded `ef` through this FFI boundary (#2275), and
    /// `min_ef <= max_ef` for `Adaptive`.
    ///
    /// # Errors
    ///
    /// Returns [`VelesError::Database`] when `ef`, `min_ef` or `max_ef` falls
    /// outside the accepted range, or `min_ef` exceeds `max_ef`.
    fn try_from(quality: SearchQuality) -> Result<Self, Self::Error> {
        let to_usize = |ef: u32| usize::try_from(ef).unwrap_or(usize::MAX);
        let quality = match quality {
            SearchQuality::Fast => velesdb_core::SearchQuality::Fast,
            SearchQuality::Balanced => velesdb_core::SearchQuality::Balanced,
            SearchQuality::Accurate => velesdb_core::SearchQuality::Accurate,
            SearchQuality::Perfect => velesdb_core::SearchQuality::Perfect,
            SearchQuality::Custom { ef } => velesdb_core::SearchQuality::Custom(to_usize(ef)),
            SearchQuality::Adaptive { min_ef, max_ef } => velesdb_core::SearchQuality::Adaptive {
                min_ef: to_usize(min_ef),
                max_ef: to_usize(max_ef),
            },
            SearchQuality::AutoTune => velesdb_core::SearchQuality::AutoTune,
        };
        velesdb_core::api_types::validate_search_quality(&quality).map_err(VelesError::database)?;
        Ok(quality)
    }
}

/// Fusion strategy for combining results from multiple vector searches.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FusionStrategy {
    /// Average scores across all queries.
    Average,
    /// Take the maximum score for each document.
    Maximum,
    /// Reciprocal Rank Fusion with configurable k parameter.
    Rrf {
        /// RRF k parameter (default: 60). Lower k emphasizes top ranks more.
        k: u32,
    },
    /// Weighted combination of average, maximum, and hit ratio.
    Weighted {
        /// Weight for average score (0.0-1.0).
        avg_weight: f32,
        /// Weight for maximum score (0.0-1.0).
        max_weight: f32,
        /// Weight for hit ratio (0.0-1.0).
        hit_weight: f32,
    },
    /// Relative Score Fusion for dense + sparse hybrid search.
    RelativeScore {
        /// Weight for the dense (vector) branch (0.0-1.0).
        dense_weight: f32,
        /// Weight for the sparse branch (0.0-1.0).
        sparse_weight: f32,
    },
    /// Weighted Reciprocal Rank Fusion with one weight per query branch.
    ///
    /// Score = Σᵢ `weights[i]` / (`rank_i` + `k`), where `rank_i` is the
    /// document's 0-based rank in branch `i`. `weights` must hold exactly one
    /// entry per vector passed to `multi_query_search`, checked at fuse time.
    WeightedRrf {
        /// Per-branch weights (non-negative, finite); count must equal the
        /// number of query vectors.
        weights: Vec<f32>,
        /// Smoothing constant (default: 60.0). Higher values dampen the
        /// advantage of the top rank.
        k: f32,
    },
}

impl TryFrom<FusionStrategy> for CoreFusionStrategy {
    type Error = VelesError;

    /// Fallible: `WeightedRrf` is built through core's validating
    /// [`CoreFusionStrategy::weighted_rrf`], so a Swift/Kotlin caller cannot
    /// reach fusion with a negative weight or a non-positive `k`.
    ///
    /// # Errors
    ///
    /// Returns [`VelesError::Database`] when a `WeightedRrf` weight or `k`
    /// fails core's validation (non-finite, negative, `k` ≤ 0).
    fn try_from(strategy: FusionStrategy) -> Result<Self, Self::Error> {
        let core = match strategy {
            FusionStrategy::Average => CoreFusionStrategy::Average,
            FusionStrategy::Maximum => CoreFusionStrategy::Maximum,
            FusionStrategy::Rrf { k } => CoreFusionStrategy::RRF { k },
            FusionStrategy::Weighted {
                avg_weight,
                max_weight,
                hit_weight,
            } => CoreFusionStrategy::Weighted {
                avg_weight,
                max_weight,
                hit_weight,
            },
            FusionStrategy::RelativeScore {
                dense_weight,
                sparse_weight,
            } => CoreFusionStrategy::RelativeScore {
                dense_weight,
                sparse_weight,
            },
            FusionStrategy::WeightedRrf { weights, k } => {
                CoreFusionStrategy::weighted_rrf(weights, k)
                    .map_err(|e| VelesError::database(e.to_string()))?
            }
        };
        Ok(core)
    }
}

impl Default for FusionStrategy {
    fn default() -> Self {
        Self::Rrf { k: 60 }
    }
}

// ============================================================================
// Data Types
// ============================================================================

/// A sparse vector represented as parallel arrays of indices and values.
///
/// Uses parallel `Vec<u32>` / `Vec<f32>` instead of `HashMap` for safe FFI
/// mapping to all mobile targets (Swift arrays, Kotlin IntArray/FloatArray).
#[derive(Debug, Clone, uniffi::Record)]
pub struct VelesSparseVector {
    /// Dimension indices (must be sorted, unique).
    pub indices: Vec<u32>,
    /// Weights corresponding to each index.
    pub values: Vec<f32>,
}

/// Configuration for Product Quantization training.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PqTrainConfig {
    /// Number of sub-quantizers (subspaces).
    pub m: u32,
    /// Number of centroids per sub-quantizer.
    pub k: u32,
    /// Whether to use Optimized Product Quantization.
    pub opq: bool,
}

/// A search result containing an ID and similarity score.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SearchResult {
    /// Vector ID.
    pub id: u64,
    /// Similarity score.
    pub score: f32,
    /// Optional payload as JSON string (populated by `query()` method).
    pub payload: Option<String>,
}

/// A point to insert into the database, or read from it.
#[derive(Debug, Clone, uniffi::Record)]
pub struct VelesPoint {
    /// Unique identifier.
    pub id: u64,
    /// Vector embedding.
    pub vector: Vec<f32>,
    /// Optional JSON payload as string.
    pub payload: Option<String>,
    /// The sparse vectors the point stores, by index name (`""` for the
    /// default one). A read returns them all, `null` when there is none; an
    /// upsert of a point without them drops the stored ones.
    #[uniffi(default = None)]
    pub sparse_vectors: Option<HashMap<String, VelesSparseVector>>,
}

impl From<velesdb_core::Point> for VelesPoint {
    fn from(point: velesdb_core::Point) -> Self {
        let sparse_vector = |vector: velesdb_core::sparse_index::SparseVector| VelesSparseVector {
            indices: vector.indices,
            values: vector.values,
        };
        Self {
            id: point.id,
            vector: point.vector,
            payload: point.payload.map(|payload| payload.to_string()),
            sparse_vectors: point.sparse_vectors.map(|named| {
                let named = named.into_iter();
                named.map(|(name, it)| (name, sparse_vector(it))).collect()
            }),
        }
    }
}

/// Individual search request within a batch.
#[derive(Debug, Clone, uniffi::Record)]
pub struct IndividualSearchRequest {
    /// Query vector.
    pub vector: Vec<f32>,
    /// Number of results.
    pub top_k: u32,
    /// Optional metadata filter as JSON string.
    pub filter: Option<String>,
}

/// Public statistics snapshot for a collection.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileCollectionStats {
    /// Total number of points currently stored.
    pub total_points: u64,
    /// Total payload footprint in bytes.
    pub payload_size_bytes: u64,
    /// Number of rows in storage.
    pub row_count: u64,
    /// Number of deleted/tombstoned rows.
    pub deleted_count: u64,
    /// Mean row size estimate in bytes.
    pub avg_row_size_bytes: u64,
    /// Total collection size estimate in bytes.
    pub total_size_bytes: u64,
    /// Number of tracked fields.
    pub field_stats_count: u32,
    /// Number of tracked columns.
    pub column_stats_count: u32,
    /// Number of tracked indexes.
    pub index_stats_count: u32,
}

impl From<velesdb_core::collection::stats::CollectionStats> for MobileCollectionStats {
    fn from(stats: velesdb_core::collection::stats::CollectionStats) -> Self {
        Self {
            total_points: stats.total_points,
            payload_size_bytes: stats.payload_size_bytes,
            row_count: stats.row_count,
            deleted_count: stats.deleted_count,
            avg_row_size_bytes: stats.avg_row_size_bytes,
            total_size_bytes: stats.total_size_bytes,
            field_stats_count: u32::try_from(stats.field_stats.len()).unwrap_or(u32::MAX),
            column_stats_count: u32::try_from(stats.column_stats.len()).unwrap_or(u32::MAX),
            index_stats_count: u32::try_from(stats.index_stats.len()).unwrap_or(u32::MAX),
        }
    }
}

/// Diagnostic snapshot of a collection's health and search readiness.
///
/// FFI mirror of [`velesdb_core::collection::CollectionDiagnostics`]. The
/// `index_health` enum is flattened to a stable lowercase string
/// (`"healthy"`, `"empty"`, `"needs_rebuild"`, `"unknown"`) with an optional
/// detail message, matching the REST and Python bindings.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileCollectionDiagnostics {
    /// Whether the collection contains at least one vector/point.
    pub has_vectors: bool,
    /// Whether the collection is ready to serve search queries.
    pub search_ready: bool,
    /// Whether a valid dimension is configured.
    pub dimension_configured: bool,
    /// Total number of points in the collection.
    pub point_count: u64,
    /// Health status of the primary search index.
    pub index_health: String,
    /// Optional detail message (e.g. the reason a rebuild is needed).
    pub index_health_detail: Option<String>,
}

impl From<velesdb_core::collection::CollectionDiagnostics> for MobileCollectionDiagnostics {
    fn from(diag: velesdb_core::collection::CollectionDiagnostics) -> Self {
        use velesdb_core::collection::IndexHealth;
        let (index_health, index_health_detail) = match diag.index_health {
            IndexHealth::Healthy => ("healthy".to_string(), None),
            IndexHealth::Empty => ("empty".to_string(), None),
            IndexHealth::NeedsRebuild(reason) => ("needs_rebuild".to_string(), Some(reason)),
            _ => ("unknown".to_string(), None),
        };
        Self {
            has_vectors: diag.has_vectors,
            search_ready: diag.search_ready,
            dimension_configured: diag.dimension_configured,
            point_count: u64::try_from(diag.point_count).unwrap_or(u64::MAX),
            index_health,
            index_health_detail,
        }
    }
}

/// Metadata and graph index details.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileIndexInfo {
    /// Node label.
    pub label: String,
    /// Property name.
    pub property: String,
    /// Index type: `hash` (graph property), `range` (graph range) or `btree`
    /// (secondary payload index, whose `label` is `secondary`).
    pub index_type: String,
    /// Number of distinct values.
    pub cardinality: u64,
    /// Estimated heap size of the index, in bytes.
    pub memory_bytes: u64,
}

impl From<velesdb_core::IndexInfo> for MobileIndexInfo {
    fn from(value: velesdb_core::IndexInfo) -> Self {
        Self {
            label: value.label,
            property: value.property,
            index_type: value.index_type,
            cardinality: u64::try_from(value.cardinality).unwrap_or(u64::MAX),
            memory_bytes: u64::try_from(value.memory_bytes).unwrap_or(u64::MAX),
        }
    }
}

/// Runtime query guardrail limits for a collection.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileQueryLimits {
    /// Maximum graph traversal depth.
    pub max_depth: u32,
    /// Maximum intermediate cardinality.
    pub max_cardinality: u64,
    /// Memory limit per query in bytes.
    pub memory_limit_bytes: u64,
    /// Query timeout in milliseconds (0 disables the timeout).
    pub timeout_ms: u64,
    /// Rate limit: max queries per second per client.
    pub rate_limit_qps: u32,
    /// Circuit breaker: failure threshold before tripping.
    pub circuit_failure_threshold: u32,
    /// Circuit breaker: recovery time in seconds.
    pub circuit_recovery_seconds: u64,
}

impl From<velesdb_core::guardrails::QueryLimits> for MobileQueryLimits {
    fn from(v: velesdb_core::guardrails::QueryLimits) -> Self {
        Self {
            max_depth: v.max_depth,
            max_cardinality: u64::try_from(v.max_cardinality).unwrap_or(u64::MAX),
            memory_limit_bytes: u64::try_from(v.memory_limit_bytes).unwrap_or(u64::MAX),
            timeout_ms: v.timeout_ms,
            rate_limit_qps: v.rate_limit_qps,
            circuit_failure_threshold: v.circuit_failure_threshold,
            circuit_recovery_seconds: v.circuit_recovery_seconds,
        }
    }
}

impl From<MobileQueryLimits> for velesdb_core::guardrails::QueryLimits {
    fn from(v: MobileQueryLimits) -> Self {
        Self {
            max_depth: v.max_depth,
            max_cardinality: usize::try_from(v.max_cardinality).unwrap_or(usize::MAX),
            memory_limit_bytes: usize::try_from(v.memory_limit_bytes).unwrap_or(usize::MAX),
            timeout_ms: v.timeout_ms,
            rate_limit_qps: v.rate_limit_qps,
            circuit_failure_threshold: v.circuit_failure_threshold,
            circuit_recovery_seconds: v.circuit_recovery_seconds,
        }
    }
}

/// Deferred indexing configuration (buffers bulk inserts before merging
/// into the HNSW index).
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileDeferredIndexerConfig {
    /// Whether deferred indexing is enabled.
    pub enabled: bool,
    /// Number of buffered points before a merge is triggered.
    pub merge_threshold: u64,
    /// Maximum buffer age in milliseconds before a forced merge. Checked
    /// at write time (no background timer): an expired buffer merges on
    /// the next write. `0` makes every write trigger a merge.
    pub max_buffer_age_ms: u64,
}

impl From<MobileDeferredIndexerConfig>
    for velesdb_core::collection::streaming::DeferredIndexerConfig
{
    fn from(v: MobileDeferredIndexerConfig) -> Self {
        Self {
            enabled: v.enabled,
            merge_threshold: usize::try_from(v.merge_threshold).unwrap_or(usize::MAX),
            max_buffer_age_ms: v.max_buffer_age_ms,
        }
    }
}

/// Async index builder configuration: `upsert_bulk` defers linking its points
/// into the HNSW graph, and searches find them meanwhile.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileAsyncIndexBuilderConfig {
    /// Number of pending points at which `upsert_bulk` links them into the
    /// graph; a flush links whatever is pending.
    pub merge_threshold: u64,
    /// Reserved — core parses it and reads it nowhere: a flush links on
    /// core's dedicated graph pool (`graph_pool`), not the global thread
    /// pool, and this knob changes nothing.
    pub segment_count: Option<u32>,
}

impl From<MobileAsyncIndexBuilderConfig>
    for velesdb_core::collection::streaming::AsyncIndexBuilderConfig
{
    fn from(v: MobileAsyncIndexBuilderConfig) -> Self {
        Self {
            merge_threshold: usize::try_from(v.merge_threshold).unwrap_or(usize::MAX),
            segment_count: v.segment_count.map(|s| s as usize),
        }
    }
}

/// Configuration for streaming ingestion on a collection.
///
/// FFI mirror of [`velesdb_core::StreamingConfig`]. Fields are `u64` for
/// portable mapping to Swift/Kotlin; they are narrowed to `usize`/`u64` when
/// converted to the core type. Engine defaults are `buffer_size=10000`,
/// `batch_size=128`, `flush_interval_ms=50`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileStreamingConfig {
    /// Capacity of the bounded channel (backpressure threshold). Default 10000.
    pub buffer_size: u64,
    /// Number of points that trigger an immediate micro-batch flush. Default 128.
    pub batch_size: u64,
    /// Maximum time (ms) before a partial batch is flushed. Default 50.
    pub flush_interval_ms: u64,
}

/// Post-creation overrides for advanced collection configuration.
///
/// Each field uses `Some` to set the value and `None` to leave it
/// unchanged. Unlike the Python binding, mobile cannot express the
/// "clear" state (it maps `None` to "leave unchanged").
#[derive(Debug, Clone, uniffi::Record)]
pub struct MobileAdvancedConfig {
    /// PQ rescore oversampling factor; `None` leaves it unchanged.
    pub pq_rescore_oversampling: Option<u32>,
    /// Deferred indexing config; `None` leaves it unchanged.
    pub deferred_indexing: Option<MobileDeferredIndexerConfig>,
    /// Async index builder config; `None` leaves it unchanged.
    pub async_index_builder: Option<MobileAsyncIndexBuilderConfig>,
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod error_tests;
