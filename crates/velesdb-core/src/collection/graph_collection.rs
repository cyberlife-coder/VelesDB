//! `GraphCollection`: knowledge graph with optional node embeddings.
//!
//! # Design
//!
//! `GraphCollection` is a pure newtype over `Collection` (C-02).
//! All graph state (edge store, property/range indexes, node payloads, optional
//! HNSW for node embeddings) lives inside the single `inner: Collection`.
//! The graph schema and embedding dimension are persisted in `config.json`.
//! There are no separate engine fields — no dual-storage risk.

use std::path::PathBuf;

use crate::collection::graph::{
    EdgeRemoval, GraphEdge, GraphSchema, TraversalConfig, TraversalResult,
};
use crate::collection::types::Collection;
use crate::collection::write_telemetry::Report;
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::point::{Point, SearchResult};

/// A graph collection storing typed relationships between nodes.
///
/// Node embeddings are optional: if `dimension` is `None`, no vector index is created.
///
/// # Examples
///
/// ```rust,no_run
/// use velesdb_core::{GraphCollection, GraphSchema, GraphEdge, DistanceMetric};
///
/// let coll = GraphCollection::create(
///     "./data/kg".into(),
///     "knowledge",
///     None,                    // no embeddings
///     DistanceMetric::Cosine,  // unused when no embeddings
///     GraphSchema::schemaless(),
/// )?;
///
/// let edge = GraphEdge::new(1, 100, 200, "KNOWS")?;
/// coll.add_edge(edge)?;
/// # Ok::<(), velesdb_core::Error>(())
/// ```
#[derive(Clone)]
pub struct GraphCollection {
    /// Single source of truth — all graph state lives here (C-02 pure newtype).
    pub(crate) inner: Collection,
}

impl GraphCollection {
    // -------------------------------------------------------------------------
    // Lifecycle
    // -------------------------------------------------------------------------

    /// Creates a new `GraphCollection`.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or storage fails.
    pub fn create(
        path: PathBuf,
        name: &str,
        dimension: Option<usize>,
        metric: DistanceMetric,
        schema: GraphSchema,
    ) -> Result<Self> {
        Ok(Self {
            inner: Collection::create_graph_collection(path, name, schema, dimension, metric)?,
        })
    }

    /// Creates a new `GraphCollection`, optionally with explicit HNSW
    /// parameters for the node-embedding index.
    ///
    /// Only meaningful together with `dimension = Some(d)`: that is when a
    /// graph collection carries node embeddings and builds an HNSW index over
    /// them. Passing `hnsw_params = None` is identical to
    /// [`GraphCollection::create`].
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or storage fails.
    pub fn create_with_hnsw_params(
        path: PathBuf,
        name: &str,
        dimension: Option<usize>,
        metric: DistanceMetric,
        schema: GraphSchema,
        hnsw_params: Option<crate::index::hnsw::HnswParams>,
    ) -> Result<Self> {
        Ok(Self {
            inner: Collection::create_graph_collection_with_hnsw_params(
                path,
                name,
                schema,
                dimension,
                metric,
                hnsw_params,
            )?,
        })
    }

    /// Opens an existing `GraphCollection` from disk.
    ///
    /// # Errors
    ///
    /// Returns an error if config or storage cannot be opened.
    pub fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            inner: Collection::open(path)?,
        })
    }

    /// Consumes `self` and returns a [`VectorCollection`](super::VectorCollection)
    /// **structural view** over this graph collection's shared `inner` store.
    ///
    /// This is a purely structural re-wrap of the identical `inner: Collection`
    /// backing store into the `VectorCollection` newtype — an ordinary value
    /// move, **not** a `transmute` and not memory-unsafe. It does **not** assert
    /// that the collection is vector-kind: invoking vector-specific methods on
    /// the result returns empty or misleading state.
    ///
    /// It exists solely for the **Python binding**, whose single user-facing
    /// `Collection` type is backed by a `VectorCollection`: the binding holds a
    /// graph collection behind that type while gating vector-only operations on
    /// the real kind it tracks separately (the Python
    /// `Collection::ensure_vector` guard). The Mobile and Tauri bindings do
    /// *not* use this view — they go through the variant-checked
    /// [`AnyCollection::into_vector`](super::AnyCollection::into_vector) and
    /// reject non-vector collections. Callers that need the graph surface must
    /// use the graph API, not this view.
    ///
    /// [`MetadataCollection::into_vector_view`](super::MetadataCollection::into_vector_view)
    /// is the exact mirror for metadata collections.
    #[must_use]
    pub fn into_vector_view(self) -> super::VectorCollection {
        super::VectorCollection { inner: self.inner }
    }

    /// This graph collection's operational metrics.
    ///
    /// Reads what the edge write and traversal paths already record, so an
    /// exporter can publish it; the counters are bumped regardless of whether
    /// anything reads them.
    #[must_use]
    pub fn metrics(&self) -> &crate::collection::graph::GraphMetrics {
        // Reaches the edge store's counters directly: `Collection::graph` is
        // `pub(crate)`, and graph_api.rs — where a `Collection` accessor would
        // naturally sit — is over its frozen line budget and may only shrink.
        self.inner.graph.edge_store.metrics()
    }

    /// Flushes all state to disk.
    ///
    /// Issue #423: This fast-path flush skips `vectors.idx` serialization.
    /// The WAL provides crash recovery for the vector index.
    ///
    /// # Errors
    ///
    /// Returns an error if any flush operation fails.
    pub fn flush(&self) -> Result<()> {
        self.inner.flush()
    }

    /// Full durability flush including `vectors.idx` serialization.
    ///
    /// Issue #423: Use on graceful shutdown to avoid a full WAL replay
    /// on the next startup.
    ///
    /// # Errors
    ///
    /// Returns an error if any flush operation fails.
    pub fn flush_full(&self) -> Result<()> {
        self.inner.flush_full()
    }

    // -------------------------------------------------------------------------
    // Metadata
    // -------------------------------------------------------------------------

    /// Returns the collection name.
    #[must_use]
    pub fn name(&self) -> String {
        self.inner.config().name
    }

    /// Returns the graph schema stored in config.
    ///
    /// Returns `GraphSchema::schemaless()` for collections that have no schema set.
    #[must_use]
    pub fn schema(&self) -> GraphSchema {
        self.inner
            .graph_schema()
            .unwrap_or_else(GraphSchema::schemaless)
    }

    /// Returns `true` if this collection stores node embeddings.
    #[must_use]
    pub fn has_embeddings(&self) -> bool {
        self.inner.has_embeddings()
    }

    // -------------------------------------------------------------------------
    // Graph operations — delegate to Collection graph API
    // -------------------------------------------------------------------------

    /// Adds an edge between two nodes.
    ///
    /// # Errors
    ///
    /// - Returns `Error::EdgeExists` if an edge with the same ID already exists.
    /// - Returns `Error::NodeNotFound` if the source or the target is no
    ///   stored node ([`node_is_stored`](Self::node_is_stored)).
    /// - Returns `Error::SchemaValidation` if the properties nest deeper than
    ///   [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH).
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{GraphCollection, GraphSchema, GraphEdge, DistanceMetric};
    /// # let coll = GraphCollection::create("./data/kg".into(), "kg", None, DistanceMetric::Cosine, GraphSchema::schemaless())?;
    /// let edge = GraphEdge::new(1, 100, 200, "KNOWS")?;
    /// coll.add_edge(edge)?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn add_edge(&self, edge: GraphEdge) -> Result<()> {
        self.inner.add_edge(edge)
    }

    /// Adds multiple edges in batch (much faster than calling add_edge in a loop).
    ///
    /// Acquires locks once for the entire batch and rebuilds the CSR snapshot
    /// once at the end. Duplicate edge IDs are silently skipped.
    ///
    /// # Returns
    ///
    /// Number of edges successfully added.
    ///
    /// # Errors
    ///
    /// Returns an error if WAL durability logging fails for graph
    /// collections (fail-closed: the in-memory store is not mutated), and
    /// `Error::SchemaValidation`, before anything is written, if any edge's
    /// properties nest deeper than
    /// [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH).
    pub fn add_edges_batch(&self, edges: Vec<GraphEdge>) -> Result<usize> {
        self.inner.add_edges_batch(edges)
    }

    /// Returns edges, optionally filtered by label.
    #[must_use]
    pub fn get_edges(&self, label: Option<&str>) -> Vec<GraphEdge> {
        match label {
            Some(lbl) => self.inner.get_edges_by_label(lbl),
            None => self.inner.get_all_edges(),
        }
    }

    /// Returns all outgoing edges from a node.
    #[must_use]
    pub fn get_outgoing(&self, node_id: u64) -> Vec<GraphEdge> {
        self.inner.get_outgoing_edges(node_id)
    }

    /// Bounded outgoing-edge read: at most `cap` edges plus the true total
    /// degree, in O(cap) even for super-nodes (#1820).
    #[must_use]
    pub fn get_outgoing_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        self.inner.get_outgoing_edges_bounded(node_id, cap)
    }

    /// Bounded incoming-edge read: at most `cap` edges plus the true total
    /// degree, in O(cap) even for super-nodes (#1820).
    #[must_use]
    pub fn get_incoming_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        self.inner.get_incoming_edges_bounded(node_id, cap)
    }

    /// Returns all incoming edges to a node.
    #[must_use]
    pub fn get_incoming(&self, node_id: u64) -> Vec<GraphEdge> {
        self.inner.get_incoming_edges(node_id)
    }

    /// Returns the total number of edges in the graph without materializing them.
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.inner.edge_count()
    }

    /// Returns `(in_degree, out_degree)` for a node.
    #[must_use]
    pub fn node_degree(&self, node_id: u64) -> (usize, usize) {
        self.inner.get_node_degree(node_id)
    }

    /// Returns the IDs of every stored node — with an embedding, a payload
    /// or both — ascending.
    ///
    /// Nodes that appear only as edge endpoints, with nothing stored,
    /// are not included. Use [`GraphCollection::get_edges`] to discover
    /// all referenced node IDs.
    #[must_use]
    pub fn all_node_ids(&self) -> Vec<u64> {
        self.inner.all_ids()
    }

    /// Returns the next batch of points for scroll iteration.
    ///
    /// Delegates to the inner collection's `scroll_batch` (parallel
    /// implementation to [`VectorCollection::scroll_batch`](crate::VectorCollection::scroll_batch)).
    ///
    /// # Errors
    ///
    /// Returns an error if `batch_size` is 0, or, on a collection a `Database`
    /// serves, a [`GuardRailKind::Capacity`](crate::error::GuardRailKind::Capacity)
    /// refusal when it is above `search.max_results`.
    pub fn scroll_batch(
        &self,
        cursor: Option<u64>,
        batch_size: usize,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<crate::collection::ScrollBatch> {
        self.inner.scroll_within_ceiling(cursor, batch_size, filter)
    }

    /// Returns the number of nodes stored in this collection: every node,
    /// with an embedding, a payload or both, each counted once — the ids
    /// [`all_node_ids`](Self::all_node_ids) lists.
    ///
    /// A storage count, as a vector collection's `len` is: a TTL-expired node
    /// the sweep has not removed yet is still counted, while
    /// [`get`](Self::get) already reads it as `None`. Between expiry and the
    /// sweep, `len` can therefore exceed the nodes `get` returns.
    ///
    /// O(1): the size every write keeps exact (`Collection::len`), which
    /// every view of the collection reports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` if the collection stores no node at all, in O(1).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Retrieves nodes by IDs, returning `None` for missing entries.
    ///
    /// Every stored node is returned with what it stores: its payload, and
    /// its embedding as `vector` — empty for a node without one (a
    /// payload-only node, or any node of a graph without embeddings) — the
    /// rows `Collection::get` reads on a graph.
    #[must_use]
    pub fn get(&self, ids: &[u64]) -> Vec<Option<Point>> {
        self.inner.get(ids)
    }

    /// Deletes nodes by IDs.
    ///
    /// Missing IDs are silently ignored.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete(&self, ids: &[u64]) -> Result<()> {
        self.inner.delete(ids)
    }

    /// Deletes nodes by IDs and returns how many of them held a node.
    ///
    /// Same delete as [`delete`](Self::delete); the count is what it
    /// removed — a missing id counts zero, an id repeated in `ids` once.
    ///
    /// # Errors
    ///
    /// Returns an error if storage operations fail.
    pub fn delete_counted(&self, ids: &[u64]) -> Result<usize> {
        self.inner.delete_counted(ids)
    }

    /// Removes an edge from the graph by ID.
    ///
    /// Returns `true` if the edge existed and was removed, `false` otherwise —
    /// including on the genuine failure paths: a refused WAL append (logged at
    /// `error`, the store left unmutated) and an index desynchronisation inside
    /// the store. This signature cannot tell those from "already gone"; use
    /// [`try_remove_edge`](Self::try_remove_edge) when the caller must.
    #[must_use]
    pub fn remove_edge(&self, edge_id: u64) -> bool {
        self.inner.remove_edge(edge_id)
    }

    /// Removes an edge from the graph by ID, failing when the removal was
    /// attempted and did not happen.
    ///
    /// Returns `Ok(true)` if the edge existed and was removed, and `Ok(false)`
    /// if there was no such edge — removing an absent edge stays a no-op, as
    /// with [`remove_edge`](Self::remove_edge).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Storage`](crate::Error::Storage) (`VELES-006`) when the
    /// write-ahead log refuses the removal, which leaves the edge in place, or
    /// when the store finds the edge in its index but not in its source shard.
    /// `TRUNCATE` codes the same two failures the same way. Returns
    /// [`Error::CollectionDropped`](crate::Error::CollectionDropped)
    /// (`VELES-040`) when the collection was deleted since the handle was
    /// opened.
    pub fn try_remove_edge(&self, edge_id: u64) -> Result<bool> {
        self.inner.try_remove_edge(edge_id)
    }

    /// Removes an edge from the graph by ID, reporting WHY when it does not
    /// happen.
    pub(crate) fn remove_edge_detailed(&self, edge_id: u64) -> EdgeRemoval {
        self.inner.remove_edge_detailed(edge_id)
    }

    /// Removes every edge, then every node; returns `(edges, nodes)` removed.
    ///
    /// The one rule VelesQL `TRUNCATE` and the bindings' `clear` follow. Every
    /// edge is attempted even after a failure, and the nodes are removed only
    /// once no edge removal failed: deleting them anyway is what turns a
    /// surviving edge into a dangling one pointing at ids that no longer
    /// exist. It is not atomic and makes no rollback promise: removals that
    /// succeeded before a failure stay applied, and the error counts them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Storage`](crate::Error::Storage) (`VELES-006`) naming
    /// the first edge whose removal failed and how many edges were removed,
    /// the nodes left in place; or the node deletion's own error.
    pub fn truncate(&self) -> Result<(usize, usize)> {
        self.inner.run_write(|| self.truncate_rows())?
    }

    /// The write of [`Self::truncate`], with what to report of it.
    fn truncate_rows(&self) -> Result<(Report, Result<(usize, usize)>)> {
        let edges = self.get_edges(None);
        let (edge_count, failure) =
            remove_edges_reporting_failure(edges.iter().map(GraphEdge::id), |id| {
                self.remove_edge_detailed(id)
            });
        if let Some((edge_id, reason)) = failure {
            return Err(crate::Error::Storage(format!(
                "TRUNCATE removed {edge_count} of {} edges, then failed on edge {edge_id}: \
                 {reason}. The nodes were left in place; the collection is NOT empty.",
                edges.len()
            )));
        }
        let node_ids = self.all_node_ids();
        if node_ids.is_empty() {
            return Ok((Report::Deleted(0), Ok((edge_count, 0))));
        }
        let (report, removed) = self.inner.delete_rows(&node_ids)?;
        Ok((report, removed.map(|_| (edge_count, node_ids.len()))))
    }

    /// Test-only fault injection — makes the edge write-ahead log unwritable so
    /// edge removals fail while the edges themselves stay healthy.
    #[cfg(all(test, feature = "persistence"))]
    pub(crate) fn break_edge_wal_for_test(&self) -> std::io::Result<()> {
        self.inner.break_edge_wal_for_test()
    }

    /// Returns `true` if an edge with `edge_id` exists in the graph.
    #[must_use]
    pub fn has_edge(&self, edge_id: u64) -> bool {
        self.inner.edge_exists(edge_id)
    }

    /// Returns the edge with `edge_id`, if any.
    ///
    /// A point lookup: unlike filtering [`get_edges`](Self::get_edges), it
    /// clones only the one edge asked for.
    #[must_use]
    pub fn get_edge(&self, edge_id: u64) -> Option<GraphEdge> {
        self.inner.get_edge(edge_id)
    }

    /// Performs BFS traversal from a source node.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{GraphCollection, GraphSchema, GraphEdge, DistanceMetric};
    /// # use velesdb_core::collection::graph::TraversalConfig;
    /// # let coll = GraphCollection::create("./data/kg".into(), "kg", None, DistanceMetric::Cosine, GraphSchema::schemaless())?;
    /// let config = TraversalConfig { max_depth: 3, ..TraversalConfig::default() };
    /// let results = coll.traverse_bfs(100, &config)?;
    /// for r in &results {
    ///     println!("node={} depth={}", r.target_id, r.depth);
    /// }
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// `VELES-027` when the traversal reaches a node deeper than the
    /// collection's `max_depth` limit or more nodes than `max_cardinality`, or
    /// runs past `timeout_ms` or the deadline of `config`.
    pub fn traverse_bfs(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.inner.traverse_bfs_config(source_id, config)
    }

    /// Performs DFS traversal from a source node.
    ///
    /// Reaches the nodes [`Self::traverse_bfs`] reaches, at the same depths,
    /// in depth-first order. All of them are discovered before the first
    /// result, whatever `config.limit`: where that is more than the
    /// collection's `max_cardinality`, lower `max_depth`.
    ///
    /// # Errors
    ///
    /// `VELES-027` when the traversal reaches a node deeper than the
    /// collection's `max_depth` limit or more nodes than `max_cardinality`, or
    /// runs past `timeout_ms` or the deadline of `config`.
    pub fn traverse_dfs(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.inner.traverse_dfs_config(source_id, config)
    }

    /// Performs a BFS traversal from several start nodes at once.
    ///
    /// The results are the nearest nodes first and, at equal distance, in the
    /// order of `start_nodes`. A node near two of them is a result for each.
    /// `config.limit` is the number of results of the whole call.
    ///
    /// # Errors
    ///
    /// `VELES-027` when the traversal reaches a node deeper than the
    /// collection's `max_depth` limit or more nodes than `max_cardinality`, or
    /// runs past `timeout_ms` or the deadline of `config`.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{GraphCollection, GraphSchema, DistanceMetric};
    /// # use velesdb_core::collection::graph::TraversalConfig;
    /// # let coll = GraphCollection::create("./data/kg".into(), "kg", None, DistanceMetric::Cosine, GraphSchema::schemaless())?;
    /// let config = TraversalConfig { max_depth: 3, ..TraversalConfig::default() };
    /// let results = coll.traverse_bfs_parallel(&[100, 200, 300], &config)?;
    /// for r in &results {
    ///     println!("node={} depth={}", r.target_id, r.depth);
    /// }
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    pub fn traverse_bfs_parallel(
        &self,
        start_nodes: &[u64],
        config: &TraversalConfig,
    ) -> Result<Vec<TraversalResult>> {
        self.inner.traverse_bfs_parallel(start_nodes, config)
    }

    // -------------------------------------------------------------------------
    // Payload / node properties
    // -------------------------------------------------------------------------

    /// Inserts or updates node payload (properties).
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub fn upsert_node_payload(&self, node_id: u64, payload: &serde_json::Value) -> Result<()> {
        self.inner.store_node_payload(node_id, payload)
    }

    /// Inserts or updates many node payloads under one durability barrier.
    ///
    /// Batched counterpart of [`upsert_node_payload`](Self::upsert_node_payload),
    /// which pays a barrier per call: looping it cost one fsync per node
    /// (#2153). Duplicate ids resolve last-wins, and the batch is validated in
    /// full before anything is written, so a rejected batch commits nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails or any payload fails validation.
    pub fn upsert_node_payloads(&self, entries: &[(u64, &serde_json::Value)]) -> Result<()> {
        self.inner.store_node_payloads(entries)
    }

    /// Inserts or updates a node payload, optionally with an embedding vector.
    ///
    /// The sparse vectors the node stores are left as they are, with an
    /// embedding as without one: this call names none, so it states none
    /// (`Collection::write_back`).
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails, the vector dimension is invalid, or
    /// an embedding is supplied for a graph collection without embeddings.
    pub fn upsert_node(
        &self,
        node_id: u64,
        payload: &serde_json::Value,
        vector: Option<Vec<f32>>,
    ) -> Result<()> {
        match vector {
            Some(vector) => {
                self.inner
                    .write_back([Point::new(node_id, vector, Some(payload.clone()))])
            }
            None => self.upsert_node_payload(node_id, payload),
        }
    }

    /// Retrieves node payload; `None` for a node that stores none or whose
    /// TTL has expired, as [`get`](Self::get) reads it.
    ///
    /// # Errors
    ///
    /// Returns an error if retrieval fails.
    pub fn get_node_payload(&self, node_id: u64) -> Result<Option<serde_json::Value>> {
        self.inner.get_node_payload(node_id)
    }

    /// Whether the graph stores a node under `node_id`: an embedding, a
    /// payload or both — the nodes [`len`](Self::len) counts and
    /// [`all_node_ids`](Self::all_node_ids) lists, and the test an edge's
    /// endpoints pass ([`add_edge`](Self::add_edge)).
    ///
    /// Storage, not visibility: a TTL-expired node is hidden from
    /// [`get`](Self::get) and [`get_node_payload`](Self::get_node_payload)
    /// and still stored. Nor is it a question about the payload: for a node
    /// stored with an embedding alone this answers `true` and
    /// `get_node_payload` answers `None`.
    #[must_use]
    pub fn node_is_stored(&self, node_id: u64) -> bool {
        self.inner.node_is_stored(node_id)
    }

    // -------------------------------------------------------------------------
    // Optional embedding search
    // -------------------------------------------------------------------------

    /// Searches for similar nodes by embedding (only available if `has_embeddings()`).
    ///
    /// # Errors
    ///
    /// Returns `Error::SearchNotSupported` (`VELES-015`) if this collection
    /// has no embeddings, or `Error::DimensionMismatch` if the query
    /// dimension is wrong.
    pub fn search_by_embedding(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        // `search.max_results` bounds the caller-visible row count (#2591):
        // a `k` above it is refused; no `Database`, no ceiling.
        self.inner
            .search_by_embedding(query, self.inner.admit_result_rows(k)?)
    }

    /// Alias for [`search_by_embedding`](Self::search_by_embedding).
    ///
    /// Provided for API parity with [`crate::VectorCollection::search`].
    ///
    /// # Errors
    ///
    /// Returns `Error::SearchNotSupported` (`VELES-015`) if this collection
    /// has no embeddings, or `Error::DimensionMismatch` if the query
    /// dimension is wrong.
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        self.search_by_embedding(query, k)
    }
}

/// Removes every id via the injected `remove` closure, returning how many were
/// actually removed together with the FIRST genuine failure, if any.
///
/// Every id is attempted even after a failure — the loop never short-circuits —
/// so a failure partway through still lets the remaining ids be removed rather
/// than stranding them. [`EdgeRemoval::Absent`] is deliberately NOT a failure:
/// removing an edge that is already gone is a documented no-op that callers
/// rely on.
pub(crate) fn remove_edges_reporting_failure(
    ids: impl Iterator<Item = u64>,
    mut remove: impl FnMut(u64) -> EdgeRemoval,
) -> (usize, Option<(u64, String)>) {
    let mut removed = 0usize;
    let mut first_failure: Option<(u64, String)> = None;
    for id in ids {
        match remove(id) {
            EdgeRemoval::Removed => removed += 1,
            EdgeRemoval::Absent => {}
            EdgeRemoval::Failed(reason) => {
                if first_failure.is_none() {
                    first_failure = Some((id, reason));
                }
            }
            EdgeRemoval::Dropped(name) => {
                if first_failure.is_none() {
                    first_failure = Some((id, crate::Error::CollectionDropped(name).to_string()));
                }
            }
        }
    }
    (removed, first_failure)
}

#[cfg(test)]
#[path = "graph_collection_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "graph_collection_overwrite_race_tests.rs"]
mod overwrite_race_tests;
