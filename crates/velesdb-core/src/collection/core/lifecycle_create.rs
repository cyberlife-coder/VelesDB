//! Collection creation constructors.
//!
//! Extracted from `lifecycle.rs` to reduce NLOC below the 500 threshold.
//! Contains all `create_*` public constructors and their shared helpers.

use crate::collection::types::{Collection, CollectionConfig, CURRENT_SCHEMA_VERSION};
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::index::dir_life::Found;
use crate::index::wal_appender::in_claimed_dir;
use crate::quantization::StorageMode;
use crate::validation::validate_dimension;

use std::path::PathBuf;

impl Collection {
    /// Creates a new collection at the specified path.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    #[cfg(test)]
    pub fn create(path: PathBuf, dimension: usize, metric: DistanceMetric) -> Result<Self> {
        Self::create_with_options(path, dimension, metric, StorageMode::default())
    }

    /// Derives the collection name from the directory path.
    fn name_from_path(path: &std::path::Path) -> String {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string()
    }

    /// Builds a `CollectionConfig` with the fields common to every
    /// constructor, leaving the per-constructor fields at their `Default`
    /// (notably `metadata_only`/`graph_schema`/`embedding_dimension`/
    /// `async_index_builder`). Callers override the differing fields via
    /// struct-update syntax (`..Self::base_config(..)`).
    fn base_config(
        name: String,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
    ) -> CollectionConfig {
        CollectionConfig {
            name,
            dimension,
            metric,
            point_count: 0,
            schema_version: CURRENT_SCHEMA_VERSION,
            storage_mode,
            metadata_only: false,
            graph_schema: None,
            embedding_dimension: None,
            pq_rescore_oversampling: Some(4),
            hnsw_params: None,
            #[cfg(feature = "persistence")]
            deferred_indexing: None,
            async_index_builder: None,
            auto_reindex_config: None,
            #[cfg(feature = "persistence")]
            streaming_config: None,
            indexed_fields: std::collections::BTreeSet::new(),
        }
    }

    /// Shared init-and-persist pipeline for all `create_*` constructors.
    ///
    /// Validates dimensions (when non-zero), creates the directory, assembles
    /// the collection from the supplied config, and persists `config.json`.
    pub(super) fn create_from_config(
        path: PathBuf,
        config: CollectionConfig,
        hnsw_params: Option<crate::index::hnsw::HnswParams>,
    ) -> Result<Self> {
        check_dimension(&config)?;
        // As an open does: the directory stays the collection's whatever a
        // link on the way leads to later.
        let path = crate::index::dir_life::made(path)?;

        in_claimed_dir(&path, Found::Nothing, None, |claim| {
            let parts = Self::init_collection_parts(path.clone(), config, hnsw_params)?;
            let collection = Self::assemble(parts, claim);
            collection.save_config()?;
            Ok(collection)
        })
    }

    /// Creates a new collection with custom storage options.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the collection directory
    /// * `dimension` - Vector dimension
    /// * `metric` - Distance metric
    /// * `storage_mode` - Vector storage mode (Full, SQ8, Binary)
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    pub fn create_with_options(
        path: PathBuf,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
    ) -> Result<Self> {
        let config =
            Self::base_config(Self::name_from_path(&path), dimension, metric, storage_mode);
        Self::create_from_config(path, config, None)
    }

    /// Creates a new collection with custom HNSW parameters.
    ///
    /// This is the lowest-level vector collection constructor, giving full
    /// control over the HNSW graph topology (M, `ef_construction`) while
    /// retaining the standard storage pipeline.
    ///
    /// Uses the engine default `pq_rescore_oversampling = 4`. Callers that
    /// need to override the PQ rescore factor should use
    /// [`Collection::create_with_full_config`] instead.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    // A convenience for the lifecycle tests: production call sites use
    // `create_with_full_config`. Without it every test would restate `Some(4)`
    // for `pq_rescore_oversampling`.
    #[cfg(test)]
    pub fn create_with_hnsw_params(
        path: PathBuf,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        hnsw_params: crate::index::hnsw::HnswParams,
    ) -> Result<Self> {
        Self::create_with_full_config(path, dimension, metric, storage_mode, hnsw_params, Some(4))
    }

    /// Creates a new collection with custom HNSW parameters and an explicit
    /// PQ rescore oversampling factor.
    ///
    /// Callers pass a fully populated [`HnswParams`] (including `alpha`,
    /// `max_elements`, and any future fields) together with an explicit
    /// `pq_rescore_oversampling` override. `VectorCollection`'s constructors that take HNSW parameters
    /// call it; [`Collection::create_configured`] is what it, and a creation
    /// by the database, go through.
    ///
    /// Passing `pq_rescore_oversampling = None` keeps the on-disk config
    /// in "no explicit override" mode, which allows later migrations to
    /// recompute the factor from the dataset shape without having to
    /// distinguish a persisted explicit value from a legacy default.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config
    /// cannot be saved.
    ///
    /// [`HnswParams`]: crate::index::hnsw::HnswParams
    pub fn create_with_full_config(
        path: PathBuf,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        hnsw_params: crate::index::hnsw::HnswParams,
        pq_rescore_oversampling: Option<u32>,
    ) -> Result<Self> {
        Self::create_configured(path, dimension, metric, storage_mode, |config| {
            config.hnsw_params = Some(hnsw_params);
            config.pq_rescore_oversampling = pq_rescore_oversampling;
        })
    }

    /// Creates a new vector collection whose `config.json` is the default one
    /// of its shape as `set` leaves it. `storage_mode` wins over the copy HNSW
    /// parameters carry.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config
    /// cannot be saved.
    pub fn create_configured(
        path: PathBuf,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        set: impl FnOnce(&mut CollectionConfig),
    ) -> Result<Self> {
        let name = Self::name_from_path(&path);
        let mut config = Self::base_config(name, dimension, metric, storage_mode);
        set(&mut config);
        if let Some(params) = config.hnsw_params.as_mut() {
            params.storage_mode = storage_mode;
        }
        let hnsw_params = config.hnsw_params;
        Self::create_from_config(path, config, hnsw_params)
    }

    /// Creates a new collection with `AsyncIndexBuilder` configuration.
    ///
    /// When `async_index_builder` is `Some`, `upsert_bulk` uses the optimized
    /// V2 path: `DirectVectorWriter` + `AsyncIndexBuilder` for higher throughput.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    pub fn create_with_async_builder(
        path: PathBuf,
        dimension: usize,
        metric: DistanceMetric,
        async_builder_config: crate::collection::streaming::AsyncIndexBuilderConfig,
    ) -> Result<Self> {
        let config = CollectionConfig {
            async_index_builder: Some(async_builder_config),
            ..Self::base_config(
                Self::name_from_path(&path),
                dimension,
                metric,
                StorageMode::Full,
            )
        };
        Self::create_from_config(path, config, None)
    }

    /// Creates a new metadata-only collection (no vectors, no HNSW index).
    ///
    /// Metadata-only collections are optimized for storing reference data,
    /// catalogs, and other non-vector data. They support CRUD operations
    /// and `VelesQL` queries on payload, but NOT vector search.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    pub fn create_metadata_only(path: PathBuf, name: &str) -> Result<Self> {
        let config = CollectionConfig {
            metadata_only: true,
            ..Self::base_config(
                name.to_string(),
                0,
                DistanceMetric::Cosine,
                StorageMode::Full,
            )
        };
        Self::create_from_config(path, config, None)
    }

    /// Creates a new graph collection (with optional node embeddings).
    ///
    /// Persists `graph_schema` and `embedding_dimension` in `config.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    pub fn create_graph_collection(
        path: PathBuf,
        name: &str,
        schema: crate::collection::graph::GraphSchema,
        embedding_dim: Option<usize>,
        metric: DistanceMetric,
    ) -> Result<Self> {
        Self::create_graph_collection_with_hnsw_params(
            path,
            name,
            schema,
            embedding_dim,
            metric,
            None,
        )
    }

    /// Creates a new graph collection, optionally with explicit HNSW
    /// parameters for its node-embedding index.
    ///
    /// A graph collection with `embedding_dim = Some(d)` builds a full HNSW
    /// index over its node vectors, exactly like a vector collection, so it
    /// takes the same creation-time parameters — this is the constructor that
    /// lets the configured `[hnsw]` section reach that index (issue #2087).
    /// Passing `hnsw_params = None` reproduces
    /// [`Collection::create_graph_collection`] byte for byte.
    ///
    /// `hnsw_params` is ignored in practice when `embedding_dim` is `None`:
    /// such a collection has dimension 0 and never populates its index.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or the config cannot be saved.
    pub fn create_graph_collection_with_hnsw_params(
        path: PathBuf,
        name: &str,
        schema: crate::collection::graph::GraphSchema,
        embedding_dim: Option<usize>,
        metric: DistanceMetric,
        hnsw_params: Option<crate::index::hnsw::HnswParams>,
    ) -> Result<Self> {
        let config = CollectionConfig {
            graph_schema: Some(schema),
            embedding_dimension: embedding_dim,
            hnsw_params,
            ..Self::base_config(
                name.to_string(),
                embedding_dim.unwrap_or(0),
                metric,
                StorageMode::Full,
            )
        };
        Self::create_from_config(path, config, hnsw_params)
    }
}

/// Refuses a vector dimension out of range, where `config` stores vectors: a
/// metadata collection and a graph without embeddings have dimension 0.
fn check_dimension(config: &CollectionConfig) -> Result<()> {
    let stores_no_vector = config.metadata_only
        || (config.graph_schema.is_some() && config.embedding_dimension.is_none());
    if stores_no_vector {
        return Ok(());
    }
    validate_dimension(config.dimension)
}
