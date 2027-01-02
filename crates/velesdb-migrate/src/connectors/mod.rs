//! Source connectors for different vector databases.

pub mod chromadb;
pub mod common;
pub mod csv_file;
pub mod elasticsearch;
pub mod json_file;
pub mod milvus;
pub mod pinecone;
pub mod qdrant;
#[cfg(feature = "redis-source")]
pub mod redis;
pub mod relation_detector;
pub mod supabase;
pub mod weaviate;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use crate::error::Result;

/// A point extracted from a source database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedPoint {
    /// Unique identifier (string-based for compatibility).
    pub id: String,
    /// Vector embedding.
    pub vector: Vec<f32>,
    /// Metadata/payload.
    pub payload: HashMap<String, serde_json::Value>,
    /// The sparse vectors of the point, by the name of the index they go to:
    /// the source's own (Qdrant), or `""`, the default one (Pinecone, which
    /// has one per point). The other connectors extract none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sparse_vectors: BTreeMap<String, SourceSparseVector>,
}

/// A sparse vector as a source sends it, not checked yet: a point whose
/// arrays do not pair is refused when it is prepared, by its id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceSparseVector {
    /// Term ids.
    pub indices: Vec<u32>,
    /// The weight of each.
    pub values: Vec<f32>,
}

impl SourceSparseVector {
    /// Whether the source sent no term and no weight: no vector.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.values.is_empty()
    }
}

/// A batch of extracted points.
#[derive(Debug, Clone)]
pub struct ExtractedBatch {
    /// Points in this batch.
    pub points: Vec<ExtractedPoint>,
    /// Offset/cursor for pagination.
    pub next_offset: Option<serde_json::Value>,
    /// Whether there are more batches.
    pub has_more: bool,
}

/// Where an extract loop goes after consuming one [`ExtractedBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NextPage {
    /// The source is exhausted.
    Done,
    /// Fetch the page at this cursor next.
    At(Option<serde_json::Value>),
}

impl ExtractedBatch {
    /// Decides the next page from `has_more` alone — never from `points`
    /// being empty.
    ///
    /// A page may legitimately be empty while more follow: connectors drop
    /// points they cannot migrate after fetching a page (Qdrant skips
    /// sparse-only points), so an all-skipped page arrives as `points: []`
    /// with `has_more: true`. Stopping there would silently truncate the
    /// migration.
    ///
    /// # Errors
    ///
    /// [`Error::Extraction`](crate::error::Error::Extraction) when the source
    /// claims more pages but its cursor did not move: re-requesting the same
    /// cursor would loop forever.
    pub(crate) fn next_page(&self, current: Option<&serde_json::Value>) -> Result<NextPage> {
        if !self.has_more {
            return Ok(NextPage::Done);
        }
        if self.next_offset.as_ref() == current {
            return Err(crate::error::Error::Extraction(format!(
                "source reported more pages but its cursor did not advance (stuck at {current:?})"
            )));
        }
        Ok(NextPage::At(self.next_offset.clone()))
    }
}

/// Schema information from the source.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceSchema {
    /// Source type name.
    pub source_type: String,
    /// Collection/table name.
    pub collection: String,
    /// Vector dimension.
    pub dimension: usize,
    /// Total number of vectors (if known).
    pub total_count: Option<u64>,
    /// Available payload/metadata fields.
    pub fields: Vec<FieldInfo>,
    /// Detected vector column name (for SQL-based sources).
    #[serde(default)]
    pub vector_column: Option<String>,
    /// Detected ID column name (for SQL-based sources).
    #[serde(default)]
    pub id_column: Option<String>,
    /// Distance metric reported by the source, when the connector
    /// can introspect it (Qdrant, Pinecone, Weaviate, Milvus,
    /// ChromaDB, Supabase, Elasticsearch, Redis). File-backed
    /// connectors (JSON, CSV) leave this field empty because the
    /// source format does not carry a metric annotation.
    ///
    /// Values are normalised to the lowercase core identifiers
    /// (`"cosine"`, `"euclidean"`, `"dot"`, `"hamming"`,
    /// `"jaccard"`). Unrecognised source values are preserved
    /// verbatim so `Pipeline::check_metric_fidelity` can report
    /// them honestly in the mismatch error.
    #[serde(default)]
    pub metric: Option<String>,
}

/// Information about a payload field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldInfo {
    /// Field name.
    pub name: String,
    /// Field type (string representation).
    pub field_type: String,
    /// Whether the field is indexed.
    pub indexed: bool,
}

/// Trait for source database connectors.
///
/// Implement this trait to add support for a new vector database source.
#[async_trait]
pub trait SourceConnector: Send + Sync {
    /// Get the source type name.
    fn source_type(&self) -> &'static str;

    /// Connect to the source and validate configuration.
    async fn connect(&mut self) -> Result<()>;

    /// Get schema information from the source.
    async fn get_schema(&self) -> Result<SourceSchema>;

    /// Extract a batch of points starting from an optional offset.
    ///
    /// # Arguments
    ///
    /// * `offset` - Optional offset/cursor for pagination
    /// * `batch_size` - Maximum number of points to extract
    ///
    /// # Returns
    ///
    /// A batch of extracted points with pagination info.
    async fn extract_batch(
        &self,
        offset: Option<serde_json::Value>,
        batch_size: usize,
    ) -> Result<ExtractedBatch>;

    /// Close the connection and cleanup resources.
    async fn close(&mut self) -> Result<()>;
}

/// Create a source connector from configuration.
pub fn create_connector(config: &crate::config::SourceConfig) -> Result<Box<dyn SourceConnector>> {
    match config {
        crate::config::SourceConfig::Qdrant(cfg) => {
            Ok(Box::new(qdrant::QdrantConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::Pinecone(cfg) => {
            Ok(Box::new(pinecone::PineconeConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::Weaviate(cfg) => {
            Ok(Box::new(weaviate::WeaviateConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::Milvus(cfg) => {
            Ok(Box::new(milvus::MilvusConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::ChromaDB(cfg) => {
            Ok(Box::new(chromadb::ChromaDBConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::Supabase(cfg) => {
            Ok(Box::new(supabase::SupabaseConnector::new(cfg.clone())?))
        }
        crate::config::SourceConfig::JsonFile(cfg) => {
            Ok(Box::new(json_file::JsonFileConnector::new(cfg.clone())))
        }
        crate::config::SourceConfig::CsvFile(cfg) => {
            Ok(Box::new(csv_file::CsvFileConnector::new(cfg.clone())))
        }
        crate::config::SourceConfig::Elasticsearch(cfg) => Ok(Box::new(
            elasticsearch::ElasticsearchConnector::new(cfg.clone())?,
        )),
        #[cfg(feature = "redis-source")]
        crate::config::SourceConfig::Redis(cfg) => {
            Ok(Box::new(redis::RedisConnector::new(cfg.clone())))
        }
        #[cfg(not(feature = "redis-source"))]
        crate::config::SourceConfig::Redis(_) => Err(crate::error::Error::UnsupportedSource(
            "Redis source requires the 'redis-source' feature".to_string(),
        )),
    }
}

#[cfg(test)]
#[path = "connectors_tests.rs"]
mod tests;
