//! Qdrant vector database connector.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use tracing::{debug, info, warn};

use super::common::{check_response, create_http_client, normalise_metric};
use super::{ExtractedBatch, ExtractedPoint, SourceConnector, SourceSchema, SourceSparseVector};
use crate::config::QdrantConfig;
use crate::error::Result;
use crate::redact::redact_url;

/// Qdrant source connector.
pub struct QdrantConnector {
    config: QdrantConfig,
    client: reqwest::Client,
    /// The dense vector migrated, asked of the collection once.
    embedding: tokio::sync::OnceCell<Embedding>,
}

impl QdrantConnector {
    /// Create a new Qdrant connector.
    ///
    /// # Errors
    ///
    /// Its HTTP client cannot be built.
    pub fn new(config: QdrantConfig) -> Result<Self> {
        Ok(Self {
            config,
            client: create_http_client()?,
            embedding: tokio::sync::OnceCell::new(),
        })
    }

    /// Normalise a Qdrant distance identifier to the VelesDB core
    /// vocabulary so `Pipeline::check_metric_fidelity` can compare it
    /// against a destination collection's metric.
    ///
    /// Qdrant exposes `Cosine`, `Euclid`, `Dot`, and `Manhattan`
    /// (1.8+). VelesDB core uses `cosine`, `euclidean`, `dot`,
    /// `hamming`, `jaccard`. `Euclid` is mapped to `euclidean`;
    /// unknown values (e.g. `manhattan`) are lowercased and returned
    /// verbatim so mismatch errors stay actionable instead of being
    /// silently dropped.
    fn normalise_qdrant_metric(raw: &str) -> String {
        normalise_metric(raw, &[("euclid", "euclidean")])
    }

    /// What Qdrant says of the collection.
    async fn info(&self) -> Result<QdrantCollectionResult> {
        let resp = self.request(reqwest::Method::GET, "").send().await?;
        let checked = check_response(resp, "Qdrant", "get_schema").await?;
        let info: QdrantCollectionInfo = checked.json().await?;
        Ok(info.result)
    }

    /// The dense vector migrated: the same for the schema and every point.
    async fn embedding(&self) -> Result<&Embedding> {
        let asked = || async { Ok(self.info().await?.config.params.vectors.embedding()) };
        self.embedding.get_or_try_init(asked).await
    }

    /// Build request with optional auth.
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!(
            "{}/collections/{}{}",
            self.config.url.trim_end_matches('/'),
            self.config.collection,
            path
        );
        let mut req = self.client.request(method, &url);

        if let Some(ref key) = self.config.api_key {
            req = req.header("api-key", key);
        }

        req.header("Content-Type", "application/json")
    }
}

#[derive(Debug, Deserialize)]
struct QdrantCollectionInfo {
    result: QdrantCollectionResult,
}

#[derive(Debug, Deserialize)]
struct QdrantCollectionResult {
    vectors_count: Option<u64>,
    points_count: Option<u64>,
    config: QdrantCollectionConfig,
}

#[derive(Debug, Deserialize)]
struct QdrantCollectionConfig {
    params: QdrantParams,
}

#[derive(Debug, Deserialize)]
struct QdrantParams {
    vectors: QdrantVectorConfig,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum QdrantVectorConfig {
    Single {
        size: usize,
        #[serde(default)]
        distance: Option<String>,
    },
    Named(HashMap<String, QdrantNamedVector>),
}

#[derive(Debug, Deserialize)]
struct QdrantNamedVector {
    size: usize,
    #[serde(default)]
    distance: Option<String>,
}

impl QdrantVectorConfig {
    /// The one dense vector of a point that is migrated: the unnamed one, or
    /// of the named ones `default`, else the first by name.
    fn embedding(self) -> Embedding {
        let (name, size, distance) = match self {
            Self::Single { size, distance } => (String::new(), size, distance),
            Self::Named(mut named) => {
                let first = named.keys().min().cloned();
                let name = Some("default".to_string()).filter(|name| named.contains_key(name));
                let name = name.or(first).unwrap_or_default();
                let vector = named.remove(&name);
                let (size, distance) = vector.map_or((0, None), |it| (it.size, it.distance));
                (name, size, distance)
            }
        };
        Embedding {
            name,
            size,
            distance,
        }
    }
}

/// The dense vector of a collection that is migrated.
#[derive(Debug)]
struct Embedding {
    /// Empty for the unnamed vector: the name Qdrant gives it beside the
    /// named sparse vectors of its point.
    name: String,
    size: usize,
    distance: Option<String>,
}

#[derive(Debug, Serialize)]
struct ScrollRequest {
    limit: usize,
    with_payload: bool,
    with_vector: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ScrollResponse {
    result: ScrollResult,
}

#[derive(Debug, Deserialize)]
struct ScrollResult {
    points: Vec<QdrantPoint>,
    next_page_offset: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct QdrantPoint {
    id: QdrantPointId,
    vector: QdrantVector,
    payload: Option<HashMap<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum QdrantPointId {
    Num(u64),
    Uuid(String),
}

impl std::fmt::Display for QdrantPointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Num(n) => write!(f, "{n}"),
            Self::Uuid(s) => write!(f, "{s}"),
        }
    }
}

/// A named vector entry can be dense (array) or sparse (object with indices/values).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum QdrantNamedVectorValue {
    Dense(Vec<f32>),
    Sparse(SourceSparseVector),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum QdrantVector {
    Single(Vec<f32>),
    Named(BTreeMap<String, QdrantNamedVectorValue>),
}

impl QdrantVector {
    /// The dense vector named `embedding` and the sparse vectors, by name;
    /// empty when the point has no such dense vector.
    fn split(self, embedding: &str) -> (Vec<f32>, BTreeMap<String, SourceSparseVector>) {
        let named = match self {
            Self::Single(vector) => return (vector, BTreeMap::new()),
            Self::Named(named) => named,
        };
        let mut dense = Vec::new();
        let mut sparse = BTreeMap::new();
        for (name, value) in named {
            match value {
                QdrantNamedVectorValue::Dense(vector) => {
                    if name == embedding {
                        dense = vector;
                    }
                }
                QdrantNamedVectorValue::Sparse(vector) if vector.is_empty() => {}
                QdrantNamedVectorValue::Sparse(vector) => {
                    sparse.insert(name, vector);
                }
            }
        }
        (dense, sparse)
    }
}

impl QdrantPoint {
    /// The point, `embedding` being its dense vector; `None`, and a warning,
    /// when it has none of that name.
    fn extract(self, embedding: &str) -> Option<ExtractedPoint> {
        let (vector, sparse_vectors) = self.vector.split(embedding);
        if vector.is_empty() {
            warn!(
                point_id = %self.id,
                embedding,
                "Skipping point without the dense vector that is migrated"
            );
            return None;
        }
        Some(ExtractedPoint {
            id: self.id.to_string(),
            vector,
            payload: self.payload.unwrap_or_default(),
            sparse_vectors,
        })
    }
}

#[async_trait]
impl SourceConnector for QdrantConnector {
    fn source_type(&self) -> &'static str {
        "qdrant"
    }

    async fn connect(&mut self) -> Result<()> {
        crate::connectors::common::validate_url(&self.config.url)?;

        info!("Connecting to Qdrant at {}", redact_url(&self.config.url));

        let resp = self.request(reqwest::Method::GET, "").send().await?;
        check_response(resp, "Qdrant", "connect").await?;

        info!("Connected to Qdrant collection: {}", self.config.collection);
        Ok(())
    }

    async fn get_schema(&self) -> Result<SourceSchema> {
        let info = self.info().await?;
        let total_count = info.points_count.or(info.vectors_count);
        let asked = || async { info.config.params.vectors.embedding() };
        let embedding = self.embedding.get_or_init(asked).await;
        let dimension = embedding.size;
        let metric = embedding.distance.as_deref();
        let metric = metric.map(Self::normalise_qdrant_metric);

        info!(
            "Qdrant schema: {}D vectors, metric={:?}, {:?} total points",
            dimension, metric, total_count
        );

        Ok(SourceSchema {
            source_type: "qdrant".to_string(),
            collection: self.config.collection.clone(),
            dimension,
            total_count,
            fields: vec![], // Qdrant doesn't expose payload schema easily
            metric,
            ..Default::default()
        })
    }

    async fn extract_batch(
        &self,
        offset: Option<serde_json::Value>,
        batch_size: usize,
    ) -> Result<ExtractedBatch> {
        let request_body = ScrollRequest {
            limit: batch_size,
            with_payload: true,
            with_vector: true,
            offset,
        };

        debug!("Extracting batch from Qdrant, limit={}", batch_size);

        let resp = self
            .request(reqwest::Method::POST, "/points/scroll")
            .json(&request_body)
            .send()
            .await?;

        let checked = check_response(resp, "Qdrant", "scroll").await?;

        let scroll_resp: ScrollResponse = checked.json().await?;

        let embedding = &self.embedding().await?.name;
        let points = scroll_resp.result.points.into_iter();
        let points: Vec<ExtractedPoint> = points.filter_map(|p| p.extract(embedding)).collect();

        let has_more = scroll_resp.result.next_page_offset.is_some();

        debug!("Extracted {} points, has_more={}", points.len(), has_more);

        Ok(ExtractedBatch {
            points,
            next_offset: scroll_resp.result.next_page_offset,
            has_more,
        })
    }

    async fn close(&mut self) -> Result<()> {
        info!("Closing Qdrant connection");
        Ok(())
    }
}

#[cfg(test)]
#[path = "qdrant_tests.rs"]
mod tests;
