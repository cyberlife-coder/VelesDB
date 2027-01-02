//! Knowledge Graph Tauri commands (EPIC-061/US-008 refactoring).
//!
//! Extracted from commands.rs to improve modularity.
#![allow(clippy::missing_errors_doc)]

use crate::error::{CommandError, Error};
use crate::helpers::{parse_metric, require_graph_collection};
use crate::state::VelesDbState;
use crate::types::{
    AddEdgeRequest, AddEdgesBatchRequest, CollectionInfo, CreateGraphCollectionRequest, EdgeOutput,
    GetEdgesRequest, GetNodeDegreeRequest, NodeDegreeOutput, TraversalOutput,
    TraverseGraphParallelRequest, TraverseGraphRequest,
};
use tauri::{command, AppHandle, Runtime, State};
use velesdb_core::collection::graph::TraversalConfig;
use velesdb_core::GraphSchema;

/// Creates a graph collection with optional schema and embeddings.
///
/// When `graph_schema` is provided, it is deserialized into a [`GraphSchema`].
/// When omitted, a schemaless graph is created. If `dimension` is set, node
/// embeddings are enabled with the given metric.
#[command]
pub async fn create_graph_collection<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: CreateGraphCollectionRequest,
) -> std::result::Result<CollectionInfo, CommandError> {
    let schema = match &request.graph_schema {
        Some(json_val) => serde_json::from_value::<GraphSchema>(json_val.clone())
            .map_err(|e| Error::InvalidConfig(format!("Invalid graph schema: {e}")))?,
        None => GraphSchema::schemaless(),
    };

    let result = state
        .run_db(move |db| {
            if let Some(dim) = request.dimension {
                let metric = parse_metric(&request.metric)?;
                db.create_graph_collection_with_embeddings(&request.name, schema, dim, metric)?;
            } else {
                db.create_graph_collection(&request.name, schema)?;
            }
            crate::helpers::collection_info_of(&db, &request.name)
        })
        .await
        .map_err(CommandError::from)?;

    Ok(result)
}

/// Builds a core [`GraphEdge`](velesdb_core::GraphEdge) from raw edge fields,
/// validating the edge and its properties, which must be an object or null
/// (absent), as REST requires. Shared by [`add_edge`] and [`add_edges_batch`].
fn build_edge(
    id: u64,
    source: u64,
    target: u64,
    label: &str,
    properties: Option<serde_json::Value>,
) -> std::result::Result<velesdb_core::GraphEdge, Error> {
    let properties: std::collections::HashMap<String, serde_json::Value> = match properties {
        Some(serde_json::Value::Object(map)) => map.into_iter().collect(),
        None | Some(serde_json::Value::Null) => std::collections::HashMap::new(),
        Some(_) => {
            return Err(Error::InvalidConfig(
                "Properties must be an object or null".to_string(),
            ))
        }
    };
    velesdb_core::GraphEdge::new(id, source, target, label)
        .map_err(Error::Database)
        .map(|edge| edge.with_properties(properties))
}

/// The edges whose label, source and target match every filter given
/// (`None` matches anything).
fn keep_matching(
    edges: Vec<velesdb_core::GraphEdge>,
    label: Option<&str>,
    source: Option<u64>,
    target: Option<u64>,
) -> Vec<velesdb_core::GraphEdge> {
    edges
        .into_iter()
        .filter(|e| {
            label.is_none_or(|l| e.label() == l)
                && source.is_none_or(|s| e.source() == s)
                && target.is_none_or(|t| e.target() == t)
        })
        .collect()
}

/// Builds a [`TraversalConfig`] from the raw request fields. Shared by
/// [`traverse_graph`] and [`traverse_graph_parallel`].
fn build_traversal_config(
    max_depth: u32,
    limit: usize,
    rel_types: Option<Vec<String>>,
) -> TraversalConfig {
    TraversalConfig::with_range(1, max_depth)
        .with_limit(limit)
        .with_rel_types(rel_types.unwrap_or_default())
}

/// The traversal orders a [`traverse_graph`] request may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TraversalAlgorithm {
    Bfs,
    Dfs,
}

/// Parses a request's `algorithm` case-insensitively, as the REST traverse
/// endpoint does, and refuses any other name rather than running BFS.
fn parse_algorithm(name: &str) -> std::result::Result<TraversalAlgorithm, Error> {
    match name.to_lowercase().as_str() {
        "bfs" => Ok(TraversalAlgorithm::Bfs),
        "dfs" => Ok(TraversalAlgorithm::Dfs),
        _ => Err(Error::InvalidConfig(format!(
            "Invalid algorithm '{name}'. Use 'bfs' or 'dfs'."
        ))),
    }
}

/// Maps core traversal results into the API [`TraversalOutput`] shape. Shared by
/// [`traverse_graph`] and [`traverse_graph_parallel`].
fn to_traversal_outputs(
    results: Vec<velesdb_core::collection::graph::TraversalResult>,
) -> Vec<TraversalOutput> {
    results
        .into_iter()
        .map(|r| TraversalOutput {
            target_id: r.target_id,
            depth: r.depth,
            path: r.path,
        })
        .collect()
}

/// Adds an edge to the knowledge graph.
#[command]
pub async fn add_edge<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: AddEdgeRequest,
) -> std::result::Result<(), CommandError> {
    state
        .run_db(move |db| {
            let coll = require_graph_collection(&db, &request.collection)?;
            let edge = build_edge(
                request.id,
                request.source,
                request.target,
                &request.label,
                request.properties,
            )?;
            coll.add_edge(edge)?;
            Ok(())
        })
        .await
        .map_err(CommandError::from)
}

/// Adds multiple edges to the knowledge graph in one batched operation.
///
/// Returns the number of edges inserted.
#[command]
pub async fn add_edges_batch<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: AddEdgesBatchRequest,
) -> std::result::Result<u64, CommandError> {
    state
        .run_db(move |db| {
            let coll = require_graph_collection(&db, &request.collection)?;
            let edges = request
                .edges
                .into_iter()
                .map(|e| build_edge(e.id, e.source, e.target, &e.label, e.properties))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let added = coll.add_edges_batch(edges)?;
            Ok(u64::try_from(added).unwrap_or(u64::MAX))
        })
        .await
        .map_err(CommandError::from)
}

/// Gets edges from the knowledge graph.
#[command]
pub async fn get_edges<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: GetEdgesRequest,
) -> std::result::Result<Vec<EdgeOutput>, CommandError> {
    state
        .run_db(move |db| {
            crate::helpers::require_unscoped_read(
                &db,
                &request.collection,
                velesdb_core::observer::QueryOperationKind::GraphTraversal,
                "graph reads",
            )?;
            let coll = require_graph_collection(&db, &request.collection)?;

            let label = request.label.as_deref();
            // Start from the narrowest index, then keep what every filter
            // given matches.
            let candidates = match (request.source, request.target) {
                (Some(source), _) => coll.get_outgoing(source),
                (None, Some(target)) => coll.get_incoming(target),
                (None, None) => coll.get_edges(label),
            };
            let edges = keep_matching(candidates, label, request.source, request.target);

            Ok(edges
                .into_iter()
                .map(|e| EdgeOutput {
                    id: e.id(),
                    source: e.source(),
                    target: e.target(),
                    label: e.label().to_string(),
                    properties: serde_json::to_value(e.properties()).unwrap_or_default(),
                })
                .collect())
        })
        .await
        .map_err(CommandError::from)
}

/// Traverses the knowledge graph.
#[command]
pub async fn traverse_graph<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: TraverseGraphRequest,
) -> std::result::Result<Vec<TraversalOutput>, CommandError> {
    state
        .run_db(move |db| {
            crate::helpers::require_unscoped_read(
                &db,
                &request.collection,
                velesdb_core::observer::QueryOperationKind::GraphTraversal,
                "graph reads",
            )?;
            let algorithm = parse_algorithm(&request.algorithm)?;
            let coll = require_graph_collection(&db, &request.collection)?;

            let config =
                build_traversal_config(request.max_depth, request.limit, request.rel_types);

            let results = match algorithm {
                TraversalAlgorithm::Bfs => coll.traverse_bfs(request.source, &config)?,
                TraversalAlgorithm::Dfs => coll.traverse_dfs(request.source, &config)?,
            };

            Ok(to_traversal_outputs(results))
        })
        .await
        .map_err(CommandError::from)
}

/// Gets the in-degree and out-degree of a node.
#[command]
pub async fn get_node_degree<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: GetNodeDegreeRequest,
) -> std::result::Result<NodeDegreeOutput, CommandError> {
    state
        .run_db(move |db| {
            crate::helpers::require_unscoped_read(
                &db,
                &request.collection,
                velesdb_core::observer::QueryOperationKind::GraphTraversal,
                "graph reads",
            )?;
            let coll = require_graph_collection(&db, &request.collection)?;

            let (in_degree, out_degree) = coll.node_degree(request.node_id);

            Ok(NodeDegreeOutput {
                node_id: request.node_id,
                in_degree,
                out_degree,
            })
        })
        .await
        .map_err(CommandError::from)
}

/// Multi-source parallel BFS traversal with deduplication.
#[command]
pub async fn traverse_graph_parallel<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, VelesDbState>,
    request: TraverseGraphParallelRequest,
) -> std::result::Result<Vec<TraversalOutput>, CommandError> {
    state
        .run_db(move |db| {
            crate::helpers::require_unscoped_read(
                &db,
                &request.collection,
                velesdb_core::observer::QueryOperationKind::GraphTraversal,
                "graph reads",
            )?;
            let coll = require_graph_collection(&db, &request.collection)?;

            let config =
                build_traversal_config(request.max_depth, request.limit, request.rel_types);

            let results = coll.traverse_bfs_parallel(&request.sources, &config)?;

            Ok(to_traversal_outputs(results))
        })
        .await
        .map_err(CommandError::from)
}

#[cfg(test)]
#[path = "commands_graph_tests.rs"]
mod tests;
