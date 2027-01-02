//! Canonical request DTOs for the `VelesDB` API.

use std::collections::BTreeMap;

use serde::Deserialize;

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

use super::{
    default_avg_weight, default_collection_type, default_dense_weight, default_fusion_strategy,
    default_hit_weight, default_index_type, default_max_weight, default_metric, default_rrf_k,
    default_sparse_weight, default_storage_mode, default_top_k, default_vector_weight, serde_id,
};
use crate::point::Point;
use crate::sparse_index::SparseVector;

/// `OpenAPI` schema for the free-form metadata `filter` fields: a generic JSON
/// object with a canonical example. Defined as a helper because utoipa drops
/// the `example` when a primitive `value_type` override is used.
#[cfg(feature = "openapi")]
// `ObjectBuilder::example` is deprecated in favour of `examples`, but the
// derive-generated fields across this spec all emit the singular `example`
// key; keeping it here matches that form for a consistent document.
#[allow(deprecated)]
fn metadata_filter_schema() -> utoipa::openapi::schema::Object {
    use utoipa::openapi::schema::{ObjectBuilder, Type};
    ObjectBuilder::new()
        .schema_type(Type::Object)
        .description(Some("Optional metadata filter."))
        .example(Some(serde_json::json!({
            "condition": {"type": "eq", "field": "category", "value": "tech"}
        })))
        .build()
}

// ============================================================================
// Collection Types
// ============================================================================

/// Request to create a new collection.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateCollectionRequest {
    /// Collection name.
    #[cfg_attr(feature = "openapi", schema(example = "documents"))]
    pub name: String,
    /// Vector dimension. Required for vector collections, optional for graph collections (where it gives the nodes embeddings of this dimension), ignored for `metadata_only`.
    #[cfg_attr(feature = "openapi", schema(example = 768))]
    pub dimension: Option<usize>,
    /// Distance metric (cosine, euclidean, dot, hamming, jaccard) of a vector collection, or of a graph collection's node embeddings when `dimension` is set.
    #[serde(default = "default_metric")]
    #[cfg_attr(feature = "openapi", schema(example = "cosine"))]
    pub metric: String,
    /// Storage mode (full, sq8, binary). Defaults to full.
    #[serde(default = "default_storage_mode")]
    #[cfg_attr(feature = "openapi", schema(example = "full"))]
    pub storage_mode: String,
    /// Collection type: "vector" (default), "`metadata_only`" or "graph".
    #[serde(default = "default_collection_type")]
    #[cfg_attr(feature = "openapi", schema(example = "vector"))]
    pub collection_type: String,
    /// HNSW M parameter (number of bi-directional links per node).
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 32, nullable))]
    pub hnsw_m: Option<usize>,
    /// HNSW `ef_construction` parameter (candidate list size during build).
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 400, nullable))]
    pub hnsw_ef_construction: Option<usize>,
    /// Factor that widens the choice of a node's links, 1.0 or more. At 1.0,
    /// the default, that is HNSW's own rule; a larger value keeps more links
    /// and slows inserts.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 1.2, nullable))]
    pub hnsw_alpha: Option<f32>,
    /// Initial HNSW capacity (grows automatically if exceeded).
    ///
    /// Pre-sizing matters for bulk imports: the engine avoids repeated
    /// realloc-and-copy cycles when the final population is known upfront.
    /// Use this when migrating a large existing corpus into a fresh
    /// collection.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 1_000_000, nullable))]
    pub hnsw_max_elements: Option<usize>,
    /// PQ rescore oversampling factor (default 4).
    ///
    /// The search fetches `factor` times the larger of `k` and 100
    /// candidates from HNSW and ranks them on their full-precision
    /// vectors. Only
    /// meaningful for quantised storage modes (SQ8, PQ). `Some(0)` is
    /// treated as "disabled".
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 4, nullable))]
    pub pq_rescore_oversampling: Option<u32>,
    /// Deferred indexing: with `enabled: true`, inserts are buffered in
    /// memory and merged into the HNSW index in batches, when the buffer
    /// reaches `merge_threshold`.
    #[cfg(feature = "persistence")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_indexing: Option<crate::collection::streaming::DeferredIndexerConfig>,
    /// Async index builder: when present, a bulk import stores its vectors
    /// first and indexes them in batches, whenever `merge_threshold` of them
    /// wait.
    #[cfg(feature = "persistence")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_index_builder: Option<crate::collection::streaming::AsyncIndexBuilderConfig>,
    /// Graph schema (only for `collection_type = "graph"`).
    ///
    /// The graph is schemaless when the field is absent.
    #[cfg(feature = "persistence")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_schema: Option<crate::collection::graph::GraphSchema>,
}

// ============================================================================
// Sparse Vector Types
// ============================================================================

/// Input format for sparse vectors, supporting two JSON representations:
///
/// - **Parallel arrays**: `{"indices": [42, 1337], "values": [0.5, 1.2]}`
/// - **Dict format** (Qdrant-compatible): `{"42": 0.5, "1337": 1.2}`
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(
    untagged,
    expecting = "a sparse vector is two arrays, `indices` and `values`, or an object of weights by term"
)]
#[non_exhaustive]
pub enum SparseVectorInput {
    /// Canonical parallel-array format with explicit indices and values.
    Parallel {
        /// Term/dimension indices (u32).
        indices: Vec<u32>,
        /// Corresponding weights.
        values: Vec<f32>,
    },
    /// Dictionary format mapping string term IDs to weights.
    Dict(BTreeMap<String, f32>),
}

/// Maximum non-zero entries (NNZ) allowed in a single sparse vector.
///
/// Prevents memory amplification: a 100 MB JSON body of sparse indices/values
/// can decompress to a much larger in-memory `Vec<(u32, f32)>`. Sparse NLP
/// embeddings (SPLADE, BM25) typically have < 1 K NNZ; 65 536 (64 × 1 K) gives headroom
/// over typical workloads while bounding worst-case allocation to ~512 KB per vector.
pub const MAX_SPARSE_NNZ: usize = 65_536;

impl SparseVectorInput {
    /// Converts this input into a core `SparseVector`, validating at the API boundary.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error string on mismatched lengths, non-finite values,
    /// NNZ exceeding [`MAX_SPARSE_NNZ`], or dict keys that cannot be parsed as `u32`.
    pub fn into_sparse_vector(self) -> Result<SparseVector, String> {
        let entries = match &self {
            Self::Parallel { indices, .. } => indices.len(),
            Self::Dict(map) => map.len(),
        };
        if entries > MAX_SPARSE_NNZ {
            return Err(format!(
                "Sparse vector too large: {entries} non-zero entries (max {MAX_SPARSE_NNZ})"
            ));
        }
        self.into_sparse_vector_of_any_size()
    }

    /// [`Self::into_sparse_vector`] without its size limit, for a point that
    /// no request carries: an export may hold more than one may send.
    pub(crate) fn into_sparse_vector_of_any_size(self) -> Result<SparseVector, String> {
        match self {
            Self::Parallel { indices, values } => {
                SparseVector::try_from_parallel(&indices, &values).map_err(|e| e.to_string())
            }
            Self::Dict(map) => map
                .into_iter()
                .map(|(key, value)| dict_entry(&key, value))
                .collect::<Result<Vec<_>, _>>()
                .map(SparseVector::new),
        }
    }
}

/// One entry of [`SparseVectorInput::Dict`].
fn dict_entry(key: &str, value: f32) -> Result<(u32, f32), String> {
    if !value.is_finite() {
        return Err(format!(
            "Sparse vector value for key '{key}' is not finite: {value}"
        ));
    }
    let index = key
        .parse()
        .map_err(|_| format!("Sparse vector key '{key}' is not a valid u32 term ID"))?;
    Ok((index, value))
}

/// The two ways a point to write gives its sparse vectors. Every reader of a
/// JSON point takes both.
#[derive(Debug, Default)]
pub struct SparseVectorsInput {
    /// The one of the default index.
    pub sparse_vector: Option<SparseVectorInput>,
    /// Several, by index name (`""` for the default one, which wins over
    /// `sparse_vector`): the form a read returns.
    pub sparse_vectors: Option<BTreeMap<String, SparseVectorInput>>,
}

impl SparseVectorsInput {
    /// The vectors by index name; `None` when there is none.
    ///
    /// # Errors
    ///
    /// The refusal of one of them ([`SparseVectorInput::into_sparse_vector`]),
    /// after the name of its index.
    pub fn into_named(self) -> Result<Option<BTreeMap<String, SparseVector>>, String> {
        self.named(SparseVectorInput::into_sparse_vector)
    }

    /// [`Self::into_named`] without the size limit of a request, for a point
    /// read from a file: an export may hold more than one may send.
    ///
    /// # Errors
    ///
    /// The refusal of one of them, after the name of its index.
    pub fn into_named_of_any_size(self) -> Result<Option<BTreeMap<String, SparseVector>>, String> {
        self.named(SparseVectorInput::into_sparse_vector_of_any_size)
    }

    /// The vectors by index name, each made by `convert`.
    pub(crate) fn named(
        self,
        convert: fn(SparseVectorInput) -> Result<SparseVector, String>,
    ) -> Result<Option<BTreeMap<String, SparseVector>>, String> {
        let mut named = BTreeMap::new();
        if let Some(vector) = self.sparse_vector {
            named.insert(String::new(), convert(vector)?);
        }
        for (name, vector) in self.sparse_vectors.into_iter().flatten() {
            let vector = convert(vector).map_err(|e| format!("sparse_vectors['{name}']: {e}"))?;
            named.insert(name, vector);
        }
        Ok((!named.is_empty()).then_some(named))
    }
}

/// Fusion configuration for hybrid dense+sparse search.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct FusionRequest {
    /// Fusion strategy: "rrf", "`weighted_rrf`", "rsf" (alias
    /// "`relative_score`"), "average" (alias "avg"), "maximum" (alias
    /// "max"), or "weighted", case-insensitive — the grammar of
    /// `FusionStrategy::from_name`.
    #[cfg_attr(feature = "openapi", schema(example = "rrf"))]
    pub strategy: String,
    /// RRF k parameter (only for strategy = "rrf" or "`weighted_rrf`",
    /// default 60).
    #[serde(default)]
    pub k: Option<u32>,
    /// Dense weight (for strategy = "rsf", default 0.5, or the
    /// complement of `sparse_w` when only that one is given; for
    /// "`weighted_rrf`", the dense branch's weight — both weights
    /// required).
    #[serde(default)]
    pub dense_w: Option<f32>,
    /// Sparse weight (for strategy = "rsf", default 0.5, or the
    /// complement of `dense_w` when only that one is given; for
    /// "`weighted_rrf`", the sparse branch's weight — both weights
    /// required).
    #[serde(default)]
    pub sparse_w: Option<f32>,
    /// Weighted fusion: weight applied to the average score component
    /// (only for strategy = "weighted", default 0.6).
    #[serde(default)]
    pub avg_w: Option<f32>,
    /// Weighted fusion: weight applied to the maximum score component
    /// (only for strategy = "weighted", default 0.3).
    #[serde(default)]
    pub max_w: Option<f32>,
    /// Weighted fusion: weight applied to the hit-ratio component
    /// (only for strategy = "weighted", default 0.1).
    #[serde(default)]
    pub hit_w: Option<f32>,
}

// ============================================================================
// Point Types
// ============================================================================

/// Request to upsert points.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpsertPointsRequest {
    /// Points to upsert.
    pub points: Vec<PointRequest>,
}

/// A point to write: one of an upsert request, or the body of the streaming
/// insert endpoint.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PointRequest {
    /// Point ID.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    #[cfg_attr(feature = "openapi", schema(schema_with = serde_id::id_input_schema))]
    pub id: u64,
    /// Vector data.
    pub vector: Vec<f32>,
    /// Optional payload.
    pub payload: Option<serde_json::Value>,
    /// Single sparse vector (convenience, stored under default name `""`).
    #[serde(default)]
    pub sparse_vector: Option<SparseVectorInput>,
    /// Named sparse vectors map.
    #[serde(default)]
    pub sparse_vectors: Option<BTreeMap<String, SparseVectorInput>>,
}

impl PointRequest {
    /// The point, each of its sparse vectors made by `convert`.
    pub(crate) fn into_point(
        self,
        convert: fn(SparseVectorInput) -> Result<SparseVector, String>,
    ) -> Result<Point, String> {
        let sparse = SparseVectorsInput {
            sparse_vector: self.sparse_vector,
            sparse_vectors: self.sparse_vectors,
        };
        let sparse = sparse.named(convert)?;
        Ok(Point::with_sparse(
            self.id,
            self.vector,
            self.payload,
            sparse,
        ))
    }
}

impl TryFrom<PointRequest> for Point {
    type Error = String;

    /// The point a request writes, or why one of its sparse vectors is
    /// refused.
    fn try_from(request: PointRequest) -> Result<Self, String> {
        request.into_point(SparseVectorInput::into_sparse_vector)
    }
}

/// Request body for the enable-streaming endpoint.
///
/// All fields are optional; omitted fields fall back to the engine defaults
/// (`buffer_size = 10000`, `batch_size = 128`, `flush_interval_ms = 50`).
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct EnableStreamingRequest {
    /// Capacity of the bounded ingestion channel (backpressure threshold).
    #[serde(default)]
    pub buffer_size: Option<usize>,
    /// Number of points that trigger an immediate micro-batch flush.
    #[serde(default)]
    pub batch_size: Option<usize>,
    /// Maximum time (ms) before a partial batch is flushed.
    #[serde(default)]
    pub flush_interval_ms: Option<u64>,
}

#[cfg(feature = "persistence")]
impl EnableStreamingRequest {
    /// Builds a [`StreamingConfig`](crate::StreamingConfig), falling back to the
    /// engine default for every omitted field.
    #[must_use]
    pub fn to_config(&self) -> crate::StreamingConfig {
        let base = crate::StreamingConfig::default();
        crate::StreamingConfig {
            buffer_size: self.buffer_size.unwrap_or(base.buffer_size),
            batch_size: self.batch_size.unwrap_or(base.batch_size),
            flush_interval_ms: self.flush_interval_ms.unwrap_or(base.flush_interval_ms),
        }
    }
}

// ============================================================================
// Search Types
// ============================================================================

/// Request for vector search (dense, sparse, or hybrid).
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SearchRequest {
    /// Query vector for dense search.
    #[serde(default)]
    pub vector: Vec<f32>,
    /// Number of results to return.
    #[serde(default = "default_top_k")]
    pub top_k: usize,
    /// Search quality preset, in any letter case: `fast`, `balanced`,
    /// `accurate`, `perfect`, `autotune` (aliases `auto_tune` and `auto`),
    /// `custom:<ef>` or `adaptive:<min_ef>:<max_ef>` (`min_ef` at most
    /// `max_ef`). Any other value is refused with a `400` naming these forms
    /// (#2267). It applies only to a dense search with neither a `filter` nor
    /// `ef_search`, and a batch entry's is checked but not applied.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = "balanced"))]
    pub mode: Option<String>,
    /// HNSW `ef_search` parameter, in `[16, 4096]`: an integer outside the
    /// range is refused with a `400` naming it (#2274), and a value that is
    /// not a non-negative integer fails the body's JSON parsing with a `422`,
    /// as any mistyped field does. It wins over `mode` for a dense search with
    /// no `filter`; a filtered search applies neither, and a batch entry's is
    /// checked but not applied.
    #[serde(default)]
    // utoipa's `minimum` and `maximum` take only a literal: velesdb-server's
    // `test_openapi_ef_search_bounds_are_the_validators` pins these to
    // `MIN_EF_SEARCH` and `MAX_EF_SEARCH`.
    #[cfg_attr(
        feature = "openapi",
        schema(example = 128, minimum = 16, maximum = 4096)
    )]
    pub ef_search: Option<usize>,
    /// Time budget in milliseconds, for the access gate's answer and the search
    /// together. It can shorten the server's `timeout_ms` limit for the search,
    /// never lengthen it; `0` sets no budget and gives the search that limit. Left
    /// out, the search runs to its end. A search stopped before it ran that long,
    /// or a gate that did not answer in time, is a `408`; a search that ran as
    /// long as the server's limit is a `503`. A batch entry's is not applied.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(example = 30000))]
    pub timeout_ms: Option<u64>,
    /// Optional metadata filter.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(schema_with = metadata_filter_schema))]
    pub filter: Option<serde_json::Value>,
    /// Sparse query vector, searched in the index `sparse_index` names, or in
    /// the default one. Sent with `sparse_vectors`, it is refused with a `400`,
    /// and so is any sparse field in a batch entry.
    #[serde(default)]
    pub sparse_vector: Option<SparseVectorInput>,
    /// Sparse query vectors by the name of their index. One is searched with:
    /// the one `sparse_index` names, or the only one.
    #[serde(default)]
    pub sparse_vectors: Option<BTreeMap<String, SparseVectorInput>>,
    /// Name of the sparse index to search. Refused with a `400` when the
    /// request holds no sparse vector for it.
    #[serde(default)]
    pub sparse_index: Option<String>,
    /// Fusion configuration for hybrid search.
    #[serde(default)]
    pub fusion: Option<FusionRequest>,
}

/// Request for batch vector search.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct BatchSearchRequest {
    /// List of search requests.
    pub searches: Vec<SearchRequest>,
}

/// Request for BM25 text search.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct TextSearchRequest {
    /// Text query for full-text search.
    #[cfg_attr(feature = "openapi", schema(example = "rust programming"))]
    pub query: String,
    /// Number of results to return.
    #[serde(default = "default_top_k")]
    #[cfg_attr(feature = "openapi", schema(example = 10))]
    pub top_k: usize,
    /// Optional metadata filter.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(schema_with = metadata_filter_schema))]
    pub filter: Option<serde_json::Value>,
}

/// Request for hybrid search (vector + text).
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct HybridSearchRequest {
    /// Query vector for similarity search.
    pub vector: Vec<f32>,
    /// Text query for BM25 search.
    #[cfg_attr(feature = "openapi", schema(example = "rust programming"))]
    pub query: String,
    /// Number of results to return.
    #[serde(default = "default_top_k")]
    #[cfg_attr(feature = "openapi", schema(example = 10))]
    pub top_k: usize,
    /// Weight for vector similarity (0.0-1.0). Text weight = 1 - `vector_weight`.
    #[serde(default = "default_vector_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.5))]
    pub vector_weight: f32,
    /// Optional metadata filter.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(schema_with = metadata_filter_schema))]
    pub filter: Option<serde_json::Value>,
}

/// Request for multi-query vector search with fusion.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct MultiQuerySearchRequest {
    /// List of query vectors.
    pub vectors: Vec<Vec<f32>>,
    /// Number of results to return.
    #[serde(default = "default_top_k")]
    #[cfg_attr(feature = "openapi", schema(example = 10))]
    pub top_k: usize,
    /// Fusion strategy: "average" (alias "avg"), "maximum" (alias "max"),
    /// "rrf", "`weighted_rrf`", "weighted", or "`relative_score`" (alias
    /// "rsf"), case-insensitive — the grammar of
    /// `FusionStrategy::from_name`.
    #[serde(default = "default_fusion_strategy")]
    #[cfg_attr(feature = "openapi", schema(example = "rrf"))]
    pub strategy: String,
    /// RRF k parameter (only used when strategy = "rrf").
    #[serde(default = "default_rrf_k")]
    #[cfg_attr(feature = "openapi", schema(example = 60))]
    pub rrf_k: u32,
    /// Weighted fusion: weight for average score component.
    #[serde(default = "default_avg_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.6))]
    pub avg_weight: f32,
    /// Weighted fusion: weight for max score component.
    #[serde(default = "default_max_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.3))]
    pub max_weight: f32,
    /// Weighted fusion: weight for hit count component.
    #[serde(default = "default_hit_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.1))]
    pub hit_weight: f32,
    /// Relative score fusion: weight for the dense (vector) branch.
    #[serde(default = "default_dense_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.5))]
    pub dense_weight: f32,
    /// Relative score fusion: weight for the sparse branch.
    #[serde(default = "default_sparse_weight")]
    #[cfg_attr(feature = "openapi", schema(example = 0.5))]
    pub sparse_weight: f32,
    /// Optional metadata filter.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(schema_with = metadata_filter_schema))]
    pub filter: Option<serde_json::Value>,
}

// ============================================================================
// Query Types
// ============================================================================

/// Request for `VelesQL` query execution.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct QueryRequest {
    /// The `VelesQL` query string.
    pub query: String,
    /// Named parameters for the query.
    #[serde(default)]
    pub params: std::collections::HashMap<String, serde_json::Value>,
    /// Collection a statement without `FROM` (a top-level MATCH) runs on:
    /// passed as `params._collection` unless `params` already sets
    /// `_collection`, which wins. A statement with a `FROM` reads its `FROM`.
    #[serde(default)]
    pub collection: Option<String>,
}

/// Request for query EXPLAIN.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ExplainRequest {
    /// The `VelesQL` query string to explain.
    #[cfg_attr(
        feature = "openapi",
        schema(example = "SELECT * FROM docs WHERE category = 'tech' AND vector NEAR $v LIMIT 10")
    )]
    pub query: String,
    /// Named parameters for the query.
    #[serde(default)]
    pub params: std::collections::HashMap<String, serde_json::Value>,
    /// When true, execute the query and return actual statistics alongside the plan.
    #[serde(default)]
    pub analyze: bool,
}

// ============================================================================
// Index Management Types
// ============================================================================

/// Request to create a property index.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateIndexRequest {
    /// Node label to index.
    #[cfg_attr(feature = "openapi", schema(example = "Person"))]
    pub label: String,
    /// Property name to index.
    #[cfg_attr(feature = "openapi", schema(example = "email"))]
    pub property: String,
    /// Index type: "hash" (equality O(1)) or "range" (range queries O(log n)).
    #[serde(default = "default_index_type")]
    #[cfg_attr(feature = "openapi", schema(example = "hash"))]
    pub index_type: String,
}

// ============================================================================
// GuardRails Types
// ============================================================================

/// Request to configure query guard-rails.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct GuardRailsConfigRequest {
    /// Maximum graph traversal depth.
    #[cfg_attr(feature = "openapi", schema(example = 10))]
    pub max_depth: Option<u32>,
    /// Maximum intermediate cardinality.
    #[cfg_attr(feature = "openapi", schema(example = 100_000))]
    pub max_cardinality: Option<usize>,
    /// Memory limit per query in bytes.
    #[cfg_attr(feature = "openapi", schema(example = 104_857_600))]
    pub memory_limit_bytes: Option<usize>,
    /// Query timeout in milliseconds (0 = no timeout).
    #[cfg_attr(feature = "openapi", schema(example = 30000))]
    pub timeout_ms: Option<u64>,
    /// Rate limit: max queries per second per client.
    #[cfg_attr(feature = "openapi", schema(example = 100))]
    pub rate_limit_qps: Option<u32>,
    /// Circuit breaker: failure threshold before tripping.
    #[cfg_attr(feature = "openapi", schema(example = 5))]
    pub circuit_failure_threshold: Option<u32>,
    /// Circuit breaker: recovery time in seconds.
    #[cfg_attr(feature = "openapi", schema(example = 30))]
    pub circuit_recovery_seconds: Option<u64>,
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;
