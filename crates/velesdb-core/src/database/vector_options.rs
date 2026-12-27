//! What a caller may choose for a vector collection beside its shape.

use crate::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};
use crate::collection::CollectionConfig;
use crate::index::hnsw::HnswOverrides;

/// The settings of a vector collection given at its creation
/// ([`Database::create_vector_collection_with_settings`]), beside its
/// dimension, metric and storage mode. One left `None` is the engine's.
///
/// They are part of the creation: a collection that can be seen has them.
/// [`VectorCollection::apply_advanced_config`] changes the last three later.
///
/// [`Database::create_vector_collection_with_settings`]: crate::Database::create_vector_collection_with_settings
/// [`VectorCollection::apply_advanced_config`]: crate::VectorCollection::apply_advanced_config
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct VectorSettings {
    /// The HNSW parameters pinned, each unpinned one resolved by core.
    pub hnsw: HnswOverrides,
    /// Rescore oversampling factor of a quantized storage mode. Left out, it
    /// is 4, or none for a collection that pins an HNSW parameter.
    pub pq_rescore_oversampling: Option<u32>,
    /// Deferred indexing, in force when its `enabled` is `true`.
    pub deferred_indexing: Option<DeferredIndexerConfig>,
    /// The async index builder of bulk imports.
    pub async_index_builder: Option<AsyncIndexBuilderConfig>,
}

impl VectorSettings {
    /// Writes the settings that are given over those of `config`, the HNSW
    /// parameters aside: they are resolved with the database's own.
    pub(super) fn lay_over(self, config: &mut CollectionConfig) {
        if self.pq_rescore_oversampling.is_some() {
            config.pq_rescore_oversampling = self.pq_rescore_oversampling;
        }
        config.deferred_indexing = self.deferred_indexing;
        config.async_index_builder = self.async_index_builder;
    }
}
