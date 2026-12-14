//! Graph collection module for knowledge graph storage.
//!
//! This module provides support for heterogeneous graph collections
//! that can store both vector embeddings (Points) and structured entities (Nodes)
//! connected by typed relationships (Edges).
//!
//! # Features
//!
//! - **Heterogeneous nodes**: Multiple node types with different properties
//! - **Typed edges**: Relationships with direction and properties
//! - **Schema support**: Both strict schemas and schemaless mode
//! - **Vector integration**: Nodes can have associated embeddings
//! - **Unified storage**: Points and Nodes in the same ID space
//!
//! # Example
//!
//! Note: `GraphNode` is an exported value type for programmatic
//! construction; the query runtime itself persists node data as JSON payloads
//! (`GraphCollection::upsert_node_payload` / `INSERT NODE`) and MATCH
//! evaluates against those payloads, not against `GraphNode` instances.
//!
//! ```rust,ignore
//! use velesdb_core::collection::graph::{GraphSchema, NodeType, EdgeType, ValueType, GraphNode};
//! use std::collections::HashMap;
//!
//! // Define a schema with Person and Company nodes
//! let mut person_props = HashMap::new();
//! person_props.insert("name".to_string(), ValueType::String);
//!
//! let schema = GraphSchema::new()
//!     .with_node_type(NodeType::new("Person").with_properties(person_props))
//!     .with_node_type(NodeType::new("Company"))
//!     .with_edge_type(EdgeType::new("WORKS_AT", "Person", "Company"));
//!
//! // Create a graph node
//! let node = GraphNode::new(1, "Person")
//!     .with_vector(vec![0.1, 0.2, 0.3]);
//!
//! // Or use schemaless mode for flexibility
//! let flexible_schema = GraphSchema::schemaless();
//! ```
#![allow(clippy::doc_markdown)] // Graph docs include many domain identifiers and acronyms.

mod clustered_index;
mod csr_snapshot;
mod edge;
mod edge_concurrent;
mod edge_outcome;
mod edge_persistence;
mod edge_removal;
#[cfg(feature = "persistence")]
pub(crate) mod edge_wal;
pub(crate) mod helpers;
mod label_index;
#[cfg(test)]
mod label_index_tests;
mod label_table;
#[cfg(test)]
mod label_table_tests;
mod metrics;
mod node;
pub(crate) mod property_index;
mod range_index;
mod schema;
mod streaming;
#[cfg(test)]
mod streaming_tests;
mod traversal;
mod traversal_bidir;
mod traversal_csr;
mod traversal_dfs;
#[cfg(test)]
mod traversal_dfs_tests;
#[cfg(test)]
mod traversal_tests;

#[cfg(test)]
mod clustered_index_tests;
#[cfg(test)]
mod csr_rebuild_tests;
#[cfg(test)]
mod csr_tests;
#[cfg(test)]
mod edge_concurrent_tests;
#[cfg(test)]
mod edge_tests;
#[cfg(test)]
mod node_tests;
#[cfg(test)]
mod property_index_tests;
#[cfg(test)]
mod range_index_tests;
#[cfg(test)]
mod schema_tests;

pub use clustered_index::ClusteredIndex;
pub use csr_snapshot::{AdjacencySource, CsrSnapshot, EdgePredicate, LabelFilter, NoFilter};
pub use edge::{EdgeStore, GraphEdge};
// Re-exported for use by ConcurrentEdgeStore (Task 5) and other internal consumers.
#[allow(unused_imports)]
pub(crate) use csr_snapshot::SnapshotBuilder;
#[cfg(test)]
pub(crate) use edge_concurrent::csr_hooks;
pub use edge_concurrent::ConcurrentEdgeStore;
pub(crate) use edge_outcome::EdgeRemoval;
pub use label_index::LabelIndex;
pub use label_table::{LabelId, LabelTable};
pub use metrics::{to_prometheus as graph_metrics_to_prometheus, GraphMetrics, LatencyHistogram};
pub use node::GraphNode;
pub use property_index::PropertyIndex;
pub use range_index::RangeIndex;
pub use schema::{EdgeType, GraphSchema, NodeType, ValueType};
pub use streaming::{
    bfs_stream, concurrent_bfs_stream, BfsIterator, ConcurrentBfsIterator, StreamingConfig,
    MAX_VISITED_SIZE,
};
pub use traversal::{
    bfs_traverse, bfs_traverse_reverse, TraversalConfig, TraversalPath, TraversalResult,
    DEFAULT_MAX_DEPTH,
};
pub use traversal_bidir::bfs_traverse_both;
pub use traversal_csr::{bfs_traverse_csr, bfs_traverse_csr_filtered};
pub use traversal_dfs::dfs_traverse;
pub(crate) use traversal_dfs::dfs_traverse_with;
