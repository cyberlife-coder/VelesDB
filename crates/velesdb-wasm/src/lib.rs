// WASM bindings have different conventions - relax pedantic/nursery lints for FFI boundary
#![allow(clippy::pedantic)]
#![allow(clippy::nursery)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::needless_pass_by_value)]
#![allow(clippy::similar_names)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::unused_self)]
#![allow(clippy::redundant_closure_for_method_calls)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::manual_let_else)]

//! `VelesDB` WASM - Vector search in the browser
//!
//! This crate provides WebAssembly bindings for `VelesDB`'s core vector operations.
//! It enables browser-based vector search without any server dependency.
//!
//! # Features
//!
//! - **In-memory vector store**: Fast vector storage and retrieval
//! - **Multiple metrics**: Cosine, Euclidean, Dot Product
//! - **Half-precision**: f16/bf16 support for 50% memory reduction
//!
//! Distance kernels run on the scalar code paths of `velesdb-core` under
//! `wasm32-unknown-unknown`. Explicit WASM SIMD128 intrinsics are not wired
//! in this crate; the `wasm-opt` post-processing stage may emit SIMD128
//! opportunistically when safe, but that is an optimizer choice and is not
//! part of the public API contract.
//!
//! # Usage (JavaScript)
//!
//! ```javascript
//! import init, { VectorStore } from 'velesdb-wasm';
//!
//! await init();
//!
//! const store = new VectorStore(768, "cosine");
//! store.insert(1n, new Float32Array([0.1, 0.2, ...]));
//!
//! // Ids go in as BigInt and come back as their exact decimal strings:
//! // search() returns Array<[string, number]>
//! const results = store.search(new Float32Array([0.1, ...]), 10);
//! // results = [["1", 0.95], ["42", 0.87], ...]
//! ```

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

mod agent;
mod database;
mod database_graph;
mod exec_error;
mod filter;
mod fusion;
mod graph;
mod graph_persistence;
mod graph_store;
mod graph_worker_hints;
mod guardrails;
mod idb_helpers;
mod js_value;
/// WASM binding for `velesdb-memory`'s agent-memory wedge — see
/// [`memory_service::WasmMemoryService`], exported to JS as `MemoryService`.
mod memory_service;
/// The in-memory `MemoryStore` backend for `velesdb-memory`'s agent-memory
/// wedge — see [`memory_store::WasmStore`].
mod memory_store;
/// Wasm-local read-path control-plane hook (audit F-5.4, #1392) — see
/// [`observer::WasmObserver`].
mod observer;
mod parsing;
mod persistence;
mod serialization;
pub mod sparse;
mod store_get;
mod store_insert;
mod store_new;
mod store_search;
mod store_state;
mod text_search;
mod vector_ops;
mod vector_store;
mod vector_store_persistence;
mod velesql;
mod velesql_admin;
mod velesql_admission;
mod velesql_aggregate;
mod velesql_ddl;
mod velesql_delete;
mod velesql_exec;
mod velesql_explain;
mod velesql_fused;
mod velesql_graph;
mod velesql_helpers;
mod velesql_insert;
mod velesql_introspection;
mod velesql_join;
mod velesql_logic;
mod velesql_match;
mod velesql_match_core;
mod velesql_match_nodes;
mod velesql_match_orderby;
mod velesql_match_rows;
mod velesql_match_score;
mod velesql_match_sources;
mod velesql_orderby;
mod velesql_project;
mod velesql_result;
mod velesql_scan;
mod velesql_select;
mod velesql_setops;
mod velesql_similarity;
mod velesql_sparse;
mod velesql_update;
mod velesql_value;
mod velesql_vector_group;
mod velesql_where;
mod wasm_error;

pub use agent::SemanticMemory;
pub use database::{WasmCollectionHandle, WasmDatabase};
pub use graph::{GraphEdge, GraphNode, GraphStore};
pub use graph_persistence::GraphPersistence;
pub use memory_service::WasmMemoryService;
pub use observer::{
    WasmAccessDecision, WasmObserver, WasmQueryAccessContext, WasmQueryOperationKind,
};
pub(crate) use store_state::StoreState;
pub use vector_store::VectorStore;
pub use velesdb_core::DistanceMetric;

/// Query result for multi-model queries (EPIC-031 US-009).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    /// Node/point ID: a decimal string in JSON (`nodeId`), read back from a
    /// string or a number.
    #[serde(
        serialize_with = "velesdb_core::api_types::serde_id::serialize_id_as_string",
        deserialize_with = "velesdb_core::api_types::serde_id::deserialize_id_from_string_or_number"
    )]
    pub node_id: u64,
    /// Vector similarity score (if applicable)
    pub vector_score: Option<f32>,
    /// Graph relevance score (if applicable)
    pub graph_score: Option<f32>,
    /// Combined fused score
    pub fused_score: f32,
    /// Variable bindings/payload
    pub bindings: serde_json::Value,
    /// Column data from JOIN (if applicable)
    pub column_data: Option<serde_json::Value>,
}

/// Storage mode of a `VectorStore`, mirroring `velesdb_core::StorageMode`.
///
/// Every mode keeps the f32 vectors (4 bytes per dimension) and scores them
/// exactly, so a mode returns the same top-k and scores as a `velesdb-core`
/// collection created with it: core's quantized modes re-rank their final
/// top-k with exact f32 distances, and its `Binary` behaves as `Full`. The
/// browser store searches by brute force over every vector, which has no
/// candidate set to pre-filter, so it keeps no quantized codes: the mode is
/// accepted, persisted and reported, but saves no memory here.
#[wasm_bindgen]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageMode {
    /// Full f32 precision.
    #[default]
    Full,
    /// SQ8 in core (int8 traversal, exact f32 re-rank); exact f32 here.
    SQ8,
    /// Binary in core (behaves as `Full`); exact f32 here.
    Binary,
    /// Product Quantization in core; exact f32 here, matching core's
    /// `search_with_quality` (see `quantization_parity_tests` for core's own
    /// ADC split on its default `search()`).
    ProductQuantization,
    /// `RaBitQ` in core (quantized traversal, exact f32 re-rank); exact f32 here.
    RaBitQ,
}

/// Search result containing ID and score.
#[derive(Serialize, Deserialize)]
pub struct SearchResult {
    pub id: u64,
    pub score: f32,
}

// Console logging for debugging
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn log(s: &str);
}

#[allow(unused_macros)]
macro_rules! console_log {
    ($($t:tt)*) => (log(&format_args!($($t)*).to_string()))
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "velesql_exec_tests.rs"]
mod velesql_exec_tests;

#[cfg(test)]
#[path = "velesql_exec_ceiling_tests.rs"]
mod velesql_exec_ceiling_tests;

#[cfg(test)]
#[path = "velesql_exec_aggregate_tests.rs"]
mod velesql_exec_aggregate_tests;

#[cfg(test)]
#[path = "velesql_exec_setops_tests.rs"]
mod velesql_exec_setops_tests;

#[cfg(test)]
#[path = "velesql_exec_join_tests.rs"]
mod velesql_exec_join_tests;

#[cfg(test)]
#[path = "velesql_exec_hybrid_tests.rs"]
mod velesql_exec_hybrid_tests;

#[cfg(test)]
#[path = "velesql_exec_behavior_tests.rs"]
mod velesql_exec_behavior_tests;

#[cfg(test)]
#[path = "velesql_order_window_tests.rs"]
mod velesql_order_window_tests;

#[cfg(test)]
#[path = "velesql_exec_error_code_tests.rs"]
mod velesql_exec_error_code_tests;

#[cfg(test)]
#[path = "velesql_exec_graph_tests.rs"]
mod velesql_exec_graph_tests;

#[cfg(test)]
#[path = "velesql_executor_conformance_tests.rs"]
mod velesql_executor_conformance_tests;

#[cfg(test)]
#[path = "search_fidelity_conformance_tests.rs"]
mod search_fidelity_conformance_tests;

#[cfg(test)]
#[path = "coverage_v3_tests.rs"]
mod coverage_v3_tests;

#[cfg(test)]
#[path = "point_id_wire_tests.rs"]
mod point_id_wire_tests;

#[cfg(test)]
#[path = "explain_contract_tests.rs"]
mod explain_contract_tests;

#[cfg(test)]
#[path = "velesql_exec_read_gate_dml_tests.rs"]
mod velesql_exec_read_gate_dml_tests;

#[cfg(test)]
#[path = "graph_nodes_tests.rs"]
mod graph_nodes_tests;

// Host-only: compares the read gate with a real core `Database`, which needs
// core's `persistence` feature (see `quantization_parity_tests` below).
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "read_gate_conformance_tests.rs"]
mod read_gate_conformance_tests;

// Host-only: compares against a `velesdb-core` collection, which needs core's
// `persistence` feature — enabled by a dev-dependency that does not exist on
// `wasm32` (see `Cargo.toml`).
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "quantization_parity_tests.rs"]
mod quantization_parity_tests;

// Host-only, for the same reason: compares `GraphStore`'s DFS with the one a
// `velesdb-core` edge store runs.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "graph_dfs_conformance_tests.rs"]
mod graph_dfs_conformance_tests;
