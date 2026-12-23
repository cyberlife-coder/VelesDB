//! GraphStore bindings for VelesDB Python.
//!
//! Provides PyO3 wrappers for graph operations including:
//! - Edge management (add, get, remove)
//! - Label-based queries (US-030)
//! - BFS streaming traversal (US-032) and DFS traversal, both core's
//!
//! [EPIC-016/US-030, US-032]

use parking_lot::RwLock;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

use crate::collection_helpers::core_err;
use crate::graph::{dict_to_edge, edge_to_dict};
use velesdb_core::collection::graph::EdgeStore;

// FLAG-1 FIX: Use core's traversals instead of re-implementing BFS or DFS.
use std::time::{Duration, Instant};
use velesdb_core::collection::graph::{
    bfs_stream, bfs_traverse, bfs_traverse_both, bfs_traverse_reverse, dfs_traverse,
    StreamingConfig as CoreStreamingConfig, TraversalConfig as CoreTraversalConfig,
    TraversalResult as CoreTraversalResult,
};

/// Configuration for streaming BFS traversal.
///
/// Example:
///     >>> config = StreamingConfig(max_depth=3, max_visited=10000)
///     >>> config.relationship_types = ["KNOWS", "FOLLOWS"]
#[pyclass(from_py_object)]
#[derive(Clone)]
pub struct StreamingConfig {
    /// Maximum traversal depth (default: core's `DEFAULT_MAX_DEPTH`, 3).
    #[pyo3(get, set)]
    pub max_depth: usize,
    /// The result cap when `limit` is unset (default: 10000), and core's
    /// `max_visited_size` for `traverse_bfs_streaming`, which bounds no memory.
    #[pyo3(get, set)]
    pub max_visited: usize,
    /// Optional filter by relationship types.
    #[pyo3(get, set)]
    pub relationship_types: Option<Vec<String>>,
    /// Result cap (default: None = same as ``max_visited``, the historical
    /// behavior). Set it explicitly to decouple the result cap from
    /// ``max_visited`` — core keeps the two separate (`StreamingConfig.limit`
    /// vs `max_visited_size`).
    #[pyo3(get, set)]
    pub limit: Option<usize>,
    /// Wall-clock budget in milliseconds; when it expires mid-traversal core
    /// returns the partial result accumulated so far (default: None = no bound).
    #[pyo3(get, set)]
    pub deadline_ms: Option<u64>,
}

#[pymethods]
impl StreamingConfig {
    #[new]
    #[pyo3(signature = (max_depth=None, max_visited=10000, relationship_types=None, limit=None, deadline_ms=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        max_depth: Option<usize>,
        max_visited: usize,
        relationship_types: Option<Vec<String>>,
        limit: Option<usize>,
        deadline_ms: Option<u64>,
    ) -> Self {
        // An unset depth is core's (`StreamingConfig::default`), so the two
        // cannot drift.
        let max_depth = max_depth.unwrap_or_else(|| {
            usize::try_from(CoreStreamingConfig::default().max_depth).unwrap_or(usize::MAX)
        });
        Self {
            max_depth,
            max_visited,
            relationship_types,
            limit,
            deadline_ms,
        }
    }
}

/// Result of a BFS traversal step.
#[pyclass(frozen, from_py_object)]
#[derive(Clone)]
pub struct TraversalResult {
    /// Current depth in the traversal.
    #[pyo3(get)]
    pub depth: usize,
    /// Source node ID.
    #[pyo3(get)]
    pub source: u64,
    /// Target node ID.
    #[pyo3(get)]
    pub target: u64,
    /// Edge label.
    #[pyo3(get)]
    pub label: String,
    /// Edge ID of the last hop.
    #[pyo3(get)]
    pub edge_id: u64,
    /// Full edge-ID path from the start node to this target (core's
    /// `TraversalResult.path`); empty for the start node itself.
    #[pyo3(get)]
    pub path: Vec<u64>,
}

#[pymethods]
impl TraversalResult {
    fn __repr__(&self) -> String {
        format!(
            "TraversalResult(depth={}, source={}, target={}, label='{}')",
            self.depth, self.source, self.target, self.label
        )
    }
}

/// In-memory graph store for knowledge graph operations.
///
/// Example:
///     >>> store = GraphStore()
///     >>> store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
///     >>> edges = store.get_edges_by_label("KNOWS")
///     >>> for result in store.traverse_bfs_streaming(100, StreamingConfig()):
///     ...     print(f"Depth {result.depth}: {result.source} -> {result.target}")
#[pyclass]
pub struct GraphStore {
    inner: Arc<RwLock<EdgeStore>>,
}

#[pymethods]
impl GraphStore {
    /// Creates a new empty graph store.
    #[new]
    fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(EdgeStore::new())),
        }
    }

    /// Adds an edge to the graph.
    ///
    /// Args:
    ///     edge: Dict with keys: id (int), source (int), target (int), label (str),
    ///           properties (dict, optional)
    #[pyo3(signature = (edge))]
    fn add_edge(&self, py: Python<'_>, edge: HashMap<String, Py<PyAny>>) -> PyResult<()> {
        let graph_edge = dict_to_edge(py, &edge)?;
        py.detach(|| {
            let mut store = self.inner.write();
            store.add_edge(graph_edge).map_err(core_err)
        })
    }

    /// Gets all edges with the specified label.
    ///
    /// Args:
    ///     label: The relationship type to filter by (e.g., "KNOWS", "FOLLOWS")
    ///
    /// Returns:
    ///     List of edge dicts with keys: id, source, target, label, properties
    ///
    /// Note:
    ///     Uses internal label index for O(1) lookup per label.
    #[pyo3(signature = (label))]
    fn get_edges_by_label(&self, py: Python<'_>, label: &str) -> PyResult<Vec<Py<PyAny>>> {
        let label_owned = label.to_string();
        let edges = py.detach(|| {
            let store = self.inner.read();
            store
                .get_edges_by_label(&label_owned)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Gets outgoing edges from a node.
    #[pyo3(signature = (node_id))]
    fn get_outgoing(&self, py: Python<'_>, node_id: u64) -> PyResult<Vec<Py<PyAny>>> {
        let edges = py.detach(|| {
            let store = self.inner.read();
            store
                .get_outgoing(node_id)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Alias for `get_outgoing`.
    #[pyo3(signature = (node_id))]
    fn get_outgoing_edges(&self, py: Python<'_>, node_id: u64) -> PyResult<Vec<Py<PyAny>>> {
        self.get_outgoing(py, node_id)
    }

    /// Gets incoming edges to a node.
    #[pyo3(signature = (node_id))]
    fn get_incoming(&self, py: Python<'_>, node_id: u64) -> PyResult<Vec<Py<PyAny>>> {
        let edges = py.detach(|| {
            let store = self.inner.read();
            store
                .get_incoming(node_id)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Alias for `get_incoming`.
    #[pyo3(signature = (node_id))]
    fn get_incoming_edges(&self, py: Python<'_>, node_id: u64) -> PyResult<Vec<Py<PyAny>>> {
        self.get_incoming(py, node_id)
    }

    /// Gets outgoing edges filtered by label.
    #[pyo3(signature = (node_id, label))]
    fn get_outgoing_by_label(
        &self,
        py: Python<'_>,
        node_id: u64,
        label: &str,
    ) -> PyResult<Vec<Py<PyAny>>> {
        let label_owned = label.to_string();
        let edges = py.detach(|| {
            let store = self.inner.read();
            store
                .get_outgoing_by_label(node_id, &label_owned)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Performs streaming BFS traversal from a start node.
    ///
    /// Args:
    ///     start_node: The node ID to start traversal from
    ///     config: StreamingConfig with max_depth, max_visited, relationship_types
    ///
    /// Returns:
    ///     List of TraversalResult objects representing edge traversals.
    ///
    /// Note:
    ///     - The start node itself is NOT included in results (it has no incoming edge).
    ///     - Results represent edges traversed, not nodes visited.
    ///     - Results are capped by config.limit, else config.max_visited.
    ///     - To get the start node, query it separately before traversal.
    ///
    /// Example:
    ///     >>> config = StreamingConfig(max_depth=2, max_visited=100)
    ///     >>> for result in store.traverse_bfs_streaming(100, config):
    ///     ...     print(f"{result.source} -> {result.target}")
    #[pyo3(signature = (start_node, config))]
    fn traverse_bfs_streaming(
        &self,
        py: Python<'_>,
        start_node: u64,
        config: StreamingConfig,
    ) -> PyResult<Vec<TraversalResult>> {
        // Convert Python config to core config. `limit` defaults to the
        // historical `Some(max_visited)`; set it explicitly to decouple the
        // result cap from `max_visited`.
        let rel_types: Vec<String> = config.relationship_types.unwrap_or_default();
        let core_config = CoreStreamingConfig {
            max_depth: max_depth_u32(config.max_depth)?,
            max_visited_size: config.max_visited,
            rel_types,
            limit: config.limit.or(Some(config.max_visited)),
            deadline: config
                .deadline_ms
                .map(|ms| Instant::now() + Duration::from_millis(ms)),
        };

        // Release GIL during traversal (no Py<PyAny> involved)
        py.detach(|| {
            let store = self.inner.read();

            // FLAG-1 FIX: Use core's BfsIterator instead of re-implementing BFS.
            // Core's bfs_stream already respects config.limit.
            let results: Vec<TraversalResult> = bfs_stream(&store, start_node, core_config)
                .filter_map(|r| to_py_result(&store, start_node, &r))
                .collect();

            Ok(results)
        })
    }

    /// Removes an edge by ID.
    #[pyo3(signature = (edge_id))]
    fn remove_edge(&self, py: Python<'_>, edge_id: u64) -> PyResult<()> {
        py.detach(|| {
            let mut store = self.inner.write();
            store.remove_edge(edge_id);
        });
        Ok(())
    }

    /// Returns the number of edges in the store.
    fn edge_count(&self, py: Python<'_>) -> PyResult<usize> {
        Ok(py.detach(|| {
            let store = self.inner.read();
            store.edge_count()
        }))
    }

    /// Checks if an edge exists.
    ///
    /// Args:
    ///     edge_id: The edge ID to check
    ///
    /// Returns:
    ///     True if the edge exists, False otherwise.
    #[pyo3(signature = (edge_id))]
    fn has_edge(&self, py: Python<'_>, edge_id: u64) -> PyResult<bool> {
        Ok(py.detach(|| {
            let store = self.inner.read();
            store.get_edge(edge_id).is_some()
        }))
    }

    /// Gets the out-degree (number of outgoing edges) of a node, in O(1).
    ///
    /// Args:
    ///     node_id: The node ID
    ///
    /// Returns:
    ///     Number of outgoing edges from this node.
    #[pyo3(signature = (node_id))]
    fn out_degree(&self, py: Python<'_>, node_id: u64) -> PyResult<usize> {
        Ok(py.detach(|| {
            let store = self.inner.read();
            store.outgoing_degree(node_id)
        }))
    }

    /// Gets the in-degree (number of incoming edges) of a node, in O(1).
    ///
    /// Args:
    ///     node_id: The node ID
    ///
    /// Returns:
    ///     Number of incoming edges to this node.
    #[pyo3(signature = (node_id))]
    fn in_degree(&self, py: Python<'_>, node_id: u64) -> PyResult<usize> {
        Ok(py.detach(|| {
            let store = self.inner.read();
            store.incoming_degree(node_id)
        }))
    }

    /// Performs DFS traversal from a source node, with core's DFS
    /// (`velesdb_core::collection::graph::dfs_traverse`).
    ///
    /// Args:
    ///     source_id: Starting node ID
    ///     config: StreamingConfig with max_depth, max_visited (the result
    ///         cap, as for `traverse_bfs_streaming`), relationship_types
    ///
    /// Returns:
    ///     One TraversalResult per node reached, in depth-first order, each
    ///     describing the edge that reached it.
    ///
    /// Example:
    ///     >>> results = store.traverse_dfs(100, StreamingConfig(max_depth=3))
    ///     >>> for r in results:
    ///     ...     print(f"Depth {r.depth}: {r.source} -> {r.target}")
    #[pyo3(signature = (source_id, config))]
    fn traverse_dfs(
        &self,
        py: Python<'_>,
        source_id: u64,
        config: &StreamingConfig,
    ) -> PyResult<Vec<TraversalResult>> {
        let core_config = CoreTraversalConfig {
            min_depth: 1,
            max_depth: max_depth_u32(config.max_depth)?,
            limit: config.limit.unwrap_or(config.max_visited),
            rel_types: config.relationship_types.clone().unwrap_or_default(),
            deadline: config
                .deadline_ms
                .map(|ms| Instant::now() + Duration::from_millis(ms)),
        };

        py.detach(|| {
            let store = self.inner.read();
            Ok(dfs_traverse(&store, source_id, &core_config)
                .iter()
                .filter_map(|r| to_py_result(&store, source_id, r))
                .collect())
        })
    }

    /// Eager BFS traversal from a source node (core's `bfs_traverse` family).
    ///
    /// Args:
    ///     source_id: Starting node ID
    ///     config: StreamingConfig (max_depth, max_visited, relationship_types,
    ///         limit, deadline_ms)
    ///     direction: "forward" (outgoing edges, default), "reverse" (incoming
    ///         edges), or "both" (forward then reverse, deduplicated)
    ///
    /// Returns:
    ///     List of TraversalResult objects (each carries the full edge-ID
    ///     `path` from the start node)
    #[pyo3(signature = (source_id, config=None, direction="forward"))]
    fn traverse_bfs(
        &self,
        py: Python<'_>,
        source_id: u64,
        config: Option<StreamingConfig>,
        direction: &str,
    ) -> PyResult<Vec<TraversalResult>> {
        let config = config.unwrap_or_else(|| StreamingConfig::new(None, 10_000, None, None, None));
        let core_config = CoreTraversalConfig {
            min_depth: 1,
            max_depth: max_depth_u32(config.max_depth)?,
            limit: config.limit.unwrap_or(config.max_visited),
            rel_types: config.relationship_types.clone().unwrap_or_default(),
            deadline: config
                .deadline_ms
                .map(|ms| Instant::now() + Duration::from_millis(ms)),
        };
        let direction = direction.to_ascii_lowercase();
        py.detach(|| {
            let store = self.inner.read();
            let results = match direction.as_str() {
                "forward" | "out" | "outgoing" => bfs_traverse(&store, source_id, &core_config),
                "reverse" | "in" | "incoming" => {
                    bfs_traverse_reverse(&store, source_id, &core_config)
                }
                "both" | "bidirectional" => bfs_traverse_both(&store, source_id, &core_config),
                other => {
                    return Err(PyValueError::new_err(format!(
                        "unknown direction '{other}'; expected 'forward', 'reverse' or 'both'"
                    )))
                }
            };
            Ok(results
                .iter()
                .filter_map(|r| to_py_result(&store, source_id, r))
                .collect())
        })
    }

    /// Get a single edge by its ID.
    ///
    /// Returns:
    ///     Edge dict, or None if no edge with that ID exists
    #[pyo3(signature = (edge_id))]
    fn get_edge(&self, py: Python<'_>, edge_id: u64) -> PyResult<Option<Py<PyAny>>> {
        let edge = py.detach(|| {
            let store = self.inner.read();
            store.get_edge(edge_id).cloned()
        });
        edge.map(|e| edge_to_dict(py, &e)).transpose()
    }

    /// List all edges in the store.
    #[pyo3(signature = ())]
    fn all_edges(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let edges = py.detach(|| {
            let store = self.inner.read();
            store.all_edges().into_iter().cloned().collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Gets incoming edges to a node filtered by label.
    #[pyo3(signature = (node_id, label))]
    fn get_incoming_by_label(
        &self,
        py: Python<'_>,
        node_id: u64,
        label: &str,
    ) -> PyResult<Vec<Py<PyAny>>> {
        let label_owned = label.to_string();
        let edges = py.detach(|| {
            let store = self.inner.read();
            store
                .get_incoming_by_label(node_id, &label_owned)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        edges.iter().map(|e| edge_to_dict(py, e)).collect()
    }

    /// Remove all edges touching a node (both directions).
    ///
    /// Returns:
    ///     Number of edges removed
    #[pyo3(signature = (node_id))]
    fn remove_node_edges(&self, py: Python<'_>, node_id: u64) -> PyResult<usize> {
        Ok(py.detach(|| {
            let mut store = self.inner.write();
            let before = store.edge_count();
            store.remove_node_edges(node_id);
            before - store.edge_count()
        }))
    }
}

/// Maps a core traversal result to the step-shaped Python result: the last
/// edge of its path, `target` the node the step reaches and `source` the
/// node it leaves from — the edge's other endpoint, so a reverse or
/// bidirectional step reads the same as a forward one. A result with an
/// empty path (the source itself) has no edge and is skipped rather than
/// given a fabricated `edge_id` of 0, which could collide with a real edge
/// (FLAG-2).
fn to_py_result(
    store: &EdgeStore,
    start_node: u64,
    r: &CoreTraversalResult,
) -> Option<TraversalResult> {
    let edge_id = r.path.last().copied()?;
    let (source, label) = store
        .get_edge(edge_id)
        .map_or((start_node, String::new()), |e| {
            let from = if e.source() == r.target_id {
                e.target()
            } else {
                e.source()
            };
            (from, e.label().to_string())
        });
    // Reason: depth is a u32, which fits in usize on every supported target.
    #[allow(clippy::cast_possible_truncation)]
    Some(TraversalResult {
        depth: r.depth as usize,
        source,
        target: r.target_id,
        label,
        edge_id,
        path: r.path.clone(),
    })
}

/// A traversal depth as core takes it. A depth past `u32::MAX` is the
/// caller's argument to fix: `ValueError`, like every other bad argument of
/// this binding.
fn max_depth_u32(max_depth: usize) -> PyResult<u32> {
    u32::try_from(max_depth).map_err(|_| PyValueError::new_err("max_depth exceeds u32::MAX"))
}

#[cfg(test)]
#[path = "graph_store_tests.rs"]
mod tests;
