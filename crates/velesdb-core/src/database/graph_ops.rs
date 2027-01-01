//! Graph collection creation and retrieval operations.

use crate::collection::GraphCollection;
use crate::{CollectionType, DistanceMetric, Result};

use super::Database;

impl Database {
    /// Creates a new graph collection.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_graph_collection(
        &self,
        name: &str,
        schema: crate::collection::GraphSchema,
    ) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        let path = reserved.directory()?;
        let coll =
            GraphCollection::create(path, name, None, DistanceMetric::Cosine, schema.clone())?;
        self.register_created(reserved, coll, || CollectionType::Graph {
            dimension: None,
            metric: DistanceMetric::Cosine,
            schema,
        })
    }

    /// Creates a new graph collection with node embeddings.
    ///
    /// Unlike [`create_graph_collection`](Self::create_graph_collection), this
    /// variant configures a vector dimension and distance metric so that nodes
    /// can store embeddings and support similarity search.
    ///
    /// The node-embedding index takes its parameters from the configured
    /// `[hnsw]` section on top of the auto-tuned defaults — see
    /// `Database::resolve_hnsw_params`.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_graph_collection_with_embeddings(
        &self,
        name: &str,
        schema: crate::collection::GraphSchema,
        dimension: usize,
        metric: DistanceMetric,
    ) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        self.enforce_vector_dimension_limit(dimension)?;
        let path = reserved.directory()?;
        // #2087: node embeddings mean a real HNSW index, so the `[hnsw]`
        // section applies here exactly as it does to a vector collection.
        let params = self.resolve_hnsw_params(dimension, None, None);
        let coll = GraphCollection::create_with_hnsw_params(
            path,
            name,
            Some(dimension),
            metric,
            schema.clone(),
            params,
        )?;
        self.register_created(reserved, coll, || CollectionType::Graph {
            dimension: Some(dimension),
            metric,
            schema,
        })
    }

    /// Internal helper for `create_collection_typed` with `Graph` variant.
    pub(super) fn create_graph_collection_from_type(
        &self,
        name: &str,
        dimension: Option<usize>,
        metric: DistanceMetric,
        schema: &crate::collection::GraphSchema,
    ) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        if let Some(d) = dimension {
            self.enforce_vector_dimension_limit(d)?;
        }
        let path = reserved.directory()?;
        // #2087: only a graph collection that carries embeddings has an HNSW
        // index to configure; without a dimension there is nothing to apply.
        let params = dimension.and_then(|d| self.resolve_hnsw_params(d, None, None));
        let coll = GraphCollection::create_with_hnsw_params(
            path,
            name,
            dimension,
            metric,
            schema.clone(),
            params,
        )?;
        self.register_created(reserved, coll, || CollectionType::Graph {
            dimension,
            metric,
            schema: schema.clone(),
        })
    }
}
