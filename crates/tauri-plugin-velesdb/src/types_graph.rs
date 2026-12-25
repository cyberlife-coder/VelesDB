//! Knowledge Graph request/response DTOs extracted from `types.rs` (EPIC-015 US-001).
//!
//! Contains graph-related types: edges, traversal, node degree, and parallel traversal.
//!
//! These types are Tauri-IPC-specific because:
//! - Request types carry a `collection` field (no URL path in IPC)
//! - All types use `#[serde(rename_all = "camelCase")]` for JavaScript callers
//! - Response types like `EdgeOutput` and `TraversalOutput` project core structs
//!   into a JS-friendly shape

use serde::{Deserialize, Serialize};
use velesdb_core::api_types::serde_id;

// ============================================================================
// Default value functions (graph-specific)
// ============================================================================

/// Core's traversal defaults: a request that leaves `maxDepth` or `limit`
/// out runs with what `TraversalConfig::default()` would use.
pub(crate) fn default_max_depth() -> u32 {
    velesdb_core::collection::graph::DEFAULT_MAX_DEPTH
}

pub(crate) fn default_traverse_limit() -> usize {
    velesdb_core::collection::graph::DEFAULT_TRAVERSAL_LIMIT
}

pub(crate) fn default_algorithm() -> String {
    "bfs".to_string()
}

// ============================================================================
// Knowledge Graph Types
// ============================================================================

/// Request to add an edge to the knowledge graph.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddEdgeRequest {
    /// Collection name.
    pub collection: String,
    /// Edge ID, as a decimal string or a number.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub id: u64,
    /// Source node ID, as a decimal string or a number (as on REST).
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub source: u64,
    /// Target node ID, as a decimal string or a number (as on REST).
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub target: u64,
    /// Edge label (relationship type).
    pub label: String,
    /// Optional edge properties: an object, or null. Anything else is refused.
    #[serde(default)]
    pub properties: Option<serde_json::Value>,
}

/// A single edge inside a batched insert request.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchEdgeInput {
    /// Edge ID, as a decimal string or a number.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub id: u64,
    /// Source node ID, as a decimal string or a number (as on REST).
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub source: u64,
    /// Target node ID, as a decimal string or a number (as on REST).
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub target: u64,
    /// Edge label (relationship type).
    pub label: String,
    /// Optional edge properties: an object, or null. Anything else is refused.
    #[serde(default)]
    pub properties: Option<serde_json::Value>,
}

/// Request to add multiple edges to the knowledge graph in one operation.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddEdgesBatchRequest {
    /// Collection name.
    pub collection: String,
    /// Edges to insert.
    pub edges: Vec<BatchEdgeInput>,
}

/// Request to get edges from the knowledge graph.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetEdgesRequest {
    /// Collection name.
    pub collection: String,
    /// Optional label filter.
    pub label: Option<String>,
    /// Optional source node filter, as a decimal string or a number.
    #[serde(
        default,
        deserialize_with = "serde_id::deserialize_option_id_from_string_or_number"
    )]
    pub source: Option<u64>,
    /// Optional target node filter, as a decimal string or a number.
    #[serde(
        default,
        deserialize_with = "serde_id::deserialize_option_id_from_string_or_number"
    )]
    pub target: Option<u64>,
}

/// Request to traverse the knowledge graph.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraverseGraphRequest {
    /// Collection name.
    pub collection: String,
    /// Starting node ID, as a decimal string or a number (as on REST).
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub source: u64,
    /// Maximum traversal depth.
    #[serde(default = "default_max_depth")]
    pub max_depth: u32,
    /// Optional relationship type filter.
    pub rel_types: Option<Vec<String>>,
    /// Maximum number of results.
    #[serde(default = "default_traverse_limit")]
    pub limit: usize,
    /// Traversal algorithm: "bfs" or "dfs".
    #[serde(default = "default_algorithm")]
    pub algorithm: String,
}

/// Request to get node degree.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeDegreeRequest {
    /// Collection name.
    pub collection: String,
    /// Node ID, as a decimal string or a number.
    #[serde(deserialize_with = "serde_id::deserialize_id_from_string_or_number")]
    pub node_id: u64,
}

/// Edge output for API responses.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeOutput {
    /// Edge ID, sent as a decimal string: a derived edge id is hashed and
    /// routinely above 2^53, which a JavaScript number rounds.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    pub id: u64,
    /// Source node ID, as a decimal string (as REST's `EdgeResponse`).
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    pub source: u64,
    /// Target node ID, as a decimal string.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    pub target: u64,
    /// Edge label.
    pub label: String,
    /// Edge properties.
    pub properties: serde_json::Value,
}

/// Traversal result output.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraversalOutput {
    /// Target node ID reached, as a decimal string (as REST's
    /// `TraversalResultItem`).
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    pub target_id: u64,
    /// Depth of traversal.
    pub depth: u32,
    /// Path taken: the ids of the edges walked, in order, sent as decimal
    /// strings (see [`EdgeOutput::id`]).
    #[serde(serialize_with = "serde_id::serialize_ids_as_strings")]
    pub path: Vec<u64>,
}

/// Node degree output.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDegreeOutput {
    /// Node ID, as a decimal string.
    #[serde(serialize_with = "serde_id::serialize_id_as_string")]
    pub node_id: u64,
    /// Number of incoming edges.
    pub in_degree: usize,
    /// Number of outgoing edges.
    pub out_degree: usize,
}

/// Request for multi-source parallel BFS traversal.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraverseGraphParallelRequest {
    /// Collection name.
    pub collection: String,
    /// Source node IDs to start traversal from, each a decimal string or a
    /// number.
    #[serde(deserialize_with = "serde_id::deserialize_ids_from_string_or_number")]
    pub sources: Vec<u64>,
    /// Maximum traversal depth.
    #[serde(default = "default_max_depth")]
    pub max_depth: u32,
    /// Maximum number of results.
    #[serde(default = "default_traverse_limit")]
    pub limit: usize,
    /// Optional relationship types to follow.
    pub rel_types: Option<Vec<String>>,
}

#[cfg(test)]
#[path = "types_graph_tests.rs"]
mod tests;
