//! Graph API methods for Collection (EPIC-015 US-001).
//!
//! Exposes Knowledge Graph operations on Collection for use by
//! Tauri plugin, REST API, and other consumers.

use crate::collection::expiry::{is_payload_expired, now_unix_secs};
use crate::collection::graph::{
    EdgeRemoval, GraphEdge, GraphSchema, TraversalConfig, TraversalResult,
};
use crate::collection::search::pending::PendingRestriction;
use crate::collection::search::query::row_universe::RowUniverse;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::error::{Error, Result};
use crate::lock_audit::ReadGuard;
use crate::point::SearchResult;
use crate::scored_result::ScoredResult;
use crate::storage::{LogPayloadStorage, MmapStorage, PayloadStorage};

use super::graph_property_index_wiring::extract_labels;

/// Both stores under their read guards: what "a node is stored under this
/// id" is asked of ([`Self::contains`]), by an edge write about its
/// endpoints and by [`Collection::node_is_stored`].
///
/// While it lives, no id enters or leaves either store, so an answer stays
/// true: an edge write holds it from its endpoint check until the edge is
/// written (`Collection::validate_edge_endpoints_exist`, "Concurrency
/// guarantee"). Built only by [`Collection::stored_nodes`], which takes the
/// two guards in the lock order.
struct StoredNodes<'a> {
    vectors: ReadGuard<'a, MmapStorage>,
    payloads: ReadGuard<'a, LogPayloadStorage>,
}

impl StoredNodes<'_> {
    /// Whether a node is stored under `node_id`: the id holds a vector, a
    /// payload or both — the nodes a graph counts and reads
    /// (`RowUniverse::StoredNodes`), a payload whose TTL has passed
    /// included. Two index lookups; neither store's value is read.
    fn contains(&self, node_id: u64) -> bool {
        RowUniverse::StoredNodes.contains(&self.vectors, &self.payloads, node_id)
    }
}

impl Collection {
    /// Adds an edge to the collection's knowledge graph.
    ///
    /// # Arguments
    ///
    /// * `edge` - The edge to add (id, source, target, label, properties)
    ///
    /// # Errors
    ///
    /// Returns `Error::EdgeExists` if an edge with the same ID already exists.
    /// Returns `Error::NodeNotFound` if `source` or `target` is no stored
    /// node — an id with a vector, a payload or both, a TTL-expired one
    /// included ([`node_is_stored`](Self::node_is_stored)) — in both schema
    /// modes (issue #1470): an edge to a node that was never created would
    /// otherwise be accepted while `all_node_ids()` and MATCH never reach
    /// its endpoint (issue #1442), since both read the collection's rows —
    /// a graph's stored nodes — not the edge store. In strict mode,
    /// `Error::SchemaValidation` is still returned for actual schema-shape
    /// violations (a stored endpoint without a `_labels` type, which an
    /// embedding-only node never carries; an undeclared edge type; an
    /// endpoint type mismatch) once both endpoints are confirmed to exist.
    /// `Error::SchemaValidation` is also returned, before any lock or write,
    /// when the properties nest deeper than
    /// [`MAX_VALUE_DEPTH`](crate::validation::MAX_VALUE_DEPTH)
    /// levels, which could not be read back from disk.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::collection::graph::GraphEdge;
    ///
    /// let edge = GraphEdge::new(1, 100, 200, "KNOWS")?;
    /// collection.add_edge(edge)?;
    /// ```
    pub fn add_edge(&self, edge: GraphEdge) -> Result<()> {
        let _alive = self.alive()?;
        edge.ensure_persistable()?;

        // Position 1, hoisted before the storage guards below (positions 2
        // and 3) so the acquisition order is never 3 → 1 (see
        // docs/CONCURRENCY_MODEL.md, "Collection-level lock order").
        let schema = self.non_schemaless_graph_schema();

        // Positions 2 then 3, held from the referential-integrity check
        // through the end of the write below — see
        // `validate_edge_endpoints_exist`'s "Concurrency guarantee" doc for
        // the race this closes. Reject before any mutation so a violation
        // leaves no partial write and does not bump write_generation.
        let nodes = self.stored_nodes();
        Self::validate_edge_referential_integrity(&nodes, schema.as_ref(), &edge)?;

        self.log_and_apply_edge(edge)?;

        // Bump write generation so any cached plan for this collection is
        // invalidated on the next query (CACHE-01).
        self.generations
            .write_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // Released only now, AFTER the edge is fully durable — see the
        // concurrency guarantee this enforces.
        drop(nodes);
        Ok(())
    }

    /// Logs `edge` to the edge WAL, then applies it to the store, under the
    /// WAL lock. The caller holds the storage guards of [`Self::add_edge`].
    fn log_and_apply_edge(&self, edge: GraphEdge) -> Result<()> {
        // WAL-before-apply (crash durability): log the edge to the edge WAL
        // before mutating the in-memory store, so a crash between the two
        // replays the edge on the next open. Unconditional: the append only
        // happens when an edge IS written, so collections that never use the
        // graph dimension pay nothing — and edges on vector collections
        // (e.g. agent-memory relations) are as durable as on graph ones.
        //
        // The WAL lock spans append + apply so the WAL order always equals
        // the store-apply order (replay must resolve id collisions exactly
        // like live execution) and concurrent appends can never interleave
        // a multi-write entry. Position 3b — acquired here while STILL
        // holding `nodes` (positions 2 and 3): see `GraphStore::edge_wal_lock`.
        let mut edge_wal = self.graph.edge_wal_lock.lock();
        // An edge the store refuses is refused before it is logged: its id
        // is read under the lock every change of the store's edges holds,
        // so what the WAL holds is what the store applied. A refused edge
        // left in the WAL would be replayed onto any snapshot that no
        // longer holds the edge it collided with.
        if self.graph.edge_store.contains_edge(edge.id()) {
            return Err(Error::EdgeExists(edge.id()));
        }
        crate::collection::graph::edge_wal::wal_append_add(
            &mut edge_wal,
            &crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path),
            &edge,
        )?;

        self.graph.edge_store.add_edge(edge)
    }

    /// Adds multiple edges in batch with crash-durable WAL logging.
    ///
    /// Appends one ADD record per edge to the edge WAL (single open +
    /// fsync) BEFORE applying the batch to the in-memory store.
    ///
    /// # Returns
    ///
    /// Number of edges successfully added (duplicates are skipped).
    ///
    /// # Errors
    ///
    /// Returns an error if WAL logging fails (fail-closed: the in-memory
    /// store is not mutated when the WAL append fails). Returns
    /// `Error::NodeNotFound` if any edge's `source` or `target` is no
    /// stored node, and `Error::SchemaValidation` if any edge's properties
    /// nest too deep (see [`Self::add_edge`]); either fails the whole batch
    /// before anything is written.
    pub fn add_edges_batch(&self, edges: Vec<GraphEdge>) -> Result<usize> {
        let _alive = self.alive()?;
        if edges.is_empty() {
            return Ok(0);
        }
        edges.iter().try_for_each(GraphEdge::ensure_persistable)?;

        // Position 1, hoisted before the storage guards (see add_edge).
        let schema = self.non_schemaless_graph_schema();

        // Positions 2 then 3, held for validating the ENTIRE batch through
        // the end of the apply below — with the guards held for the whole
        // batch, "an endpoint disappears mid-batch" is impossible by
        // construction (see `validate_edge_endpoints_exist`'s concurrency
        // guarantee), so no rollback is needed. A single violating edge
        // still fails the whole batch with no partial write and no orphaned
        // WAL entry.
        let nodes = self.stored_nodes();
        for edge in &edges {
            Self::validate_edge_referential_integrity(&nodes, schema.as_ref(), edge)?;
        }

        // Unconditional WAL (see add_edge): writing edges implies wanting
        // them back after a restart, whatever the collection type. The WAL
        // lock spans append + apply (see add_edge). Position 3b, acquired
        // while STILL holding `nodes` (positions 2 and 3).
        let mut edge_wal = self.graph.edge_wal_lock.lock();
        // Only the edges the store will take are logged (see add_edge).
        let edges = self.edges_the_store_takes(edges);
        crate::collection::graph::edge_wal::wal_append_add_batch(
            &mut edge_wal,
            &crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path),
            &edges,
        )?;

        let count = self.graph.edge_store.add_edges_batch(edges);
        drop(edge_wal);

        if count > 0 {
            self.generations
                .write_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // Released only once the batch is applied (see add_edge).
        drop(nodes);
        Ok(count)
    }

    /// The edges of a batch the store will take: those whose id it does not
    /// hold, the first of each id. The caller holds the edge WAL lock, so
    /// the store's edges do not change until the batch is applied.
    fn edges_the_store_takes(&self, edges: Vec<GraphEdge>) -> Vec<GraphEdge> {
        let mut ids = std::collections::HashSet::with_capacity(edges.len());
        edges
            .into_iter()
            .filter(|edge| !self.graph.edge_store.contains_edge(edge.id()) && ids.insert(edge.id()))
            .collect()
    }

    /// Replays the edge WAL on top of the loaded `edge_store` snapshot.
    ///
    /// Called from `Collection::open` AFTER `assemble`, so the snapshot is
    /// already loaded into `self.graph.edge_store`. A missing WAL file is a cheap
    /// no-op (legacy DBs predate this feature). The edge store is mutated
    /// in place via its `&self` methods.
    ///
    /// # Errors
    ///
    /// Returns an error if the WAL file exists but cannot be read.
    #[cfg(feature = "persistence")]
    pub(crate) fn replay_edge_wal(&self) -> Result<u64> {
        use crate::collection::graph::edge_wal::{wal_path_for_edges, wal_replay};
        let wal_path = wal_path_for_edges(&self.storage.path);
        let replayed = wal_replay(
            &mut self.graph.edge_wal_lock.lock(),
            &wal_path,
            &self.graph.edge_store,
        )?;
        if replayed > 0 {
            // Refresh the CSR read snapshot so traversals see replayed edges.
            self.graph.edge_store.build_read_snapshot();
        }
        Ok(replayed)
    }

    /// Returns the collection's graph schema, but only when it declares a
    /// non-schemaless mode (`None` otherwise, including "no schema at all").
    ///
    /// Reads `config` — lock order position **1**. Callers MUST call this
    /// BEFORE [`Self::stored_nodes`] (positions 2 and 3): resolving the
    /// schema after the storage guards would invert the documented
    /// acquisition order to 3 → 1 (see `docs/CONCURRENCY_MODEL.md`,
    /// "Collection-level lock order").
    /// The clone is bound first so the `config` guard dies with that statement.
    pub(super) fn non_schemaless_graph_schema(&self) -> Option<GraphSchema> {
        let declared = self.storage.config.read().graph_schema.clone();
        match declared {
            Some(s) if !s.is_schemaless() => Some(s),
            _ => None,
        }
    }

    /// Takes both stores' read guards for an endpoint check or a
    /// [`node_is_stored`](Self::node_is_stored) answer.
    ///
    /// LOCK ORDER: vector_storage(2) before payload_storage(3) — as every
    /// read of the pair (`get_raw`, MATCH) and the delete's write of it
    /// (`write_both_stores`). The caller holds neither store's guard, and
    /// has read what it needs of `config` (1) already.
    fn stored_nodes(&self) -> StoredNodes<'_> {
        let vectors = self.storage.vector_storage.read();
        let payloads = self.storage.payload_storage.read();
        StoredNodes { vectors, payloads }
    }

    /// Enforces that both edge endpoints are stored nodes — a vector, a
    /// payload or both ([`StoredNodes::contains`]; schemaless-mode existence
    /// check — see [`Self::validate_edge_referential_integrity`]). Unlike
    /// [`Self::endpoint_node_type`], this does not require a `_labels`
    /// field — an embedding-only node or a plain (untyped) payload is
    /// enough.
    ///
    /// Takes the already-acquired storage guards by reference instead of
    /// re-locking — see the "Concurrency guarantee" section below for why a
    /// fresh lock acquisition here would be both redundant and unsafe.
    ///
    /// # Concurrency guarantee
    ///
    /// `add_edge`/`add_edges_batch` hold the READ guards of `vector_storage`
    /// and `payload_storage` ([`StoredNodes`]) from this check through the
    /// end of the edge write (WAL append + edge-store apply). An endpoint
    /// stops being stored only once neither store holds its id, and a store
    /// gives up an id only through `&mut self` (`delete`, `delete_batch`),
    /// so under its WRITE guard, which waits for these read guards whichever
    /// write asks for it: `delete()`'s node removal takes both stores'
    /// (`write_both_stores`), a metadata collection's delete and an upsert
    /// removing a stored payload the payload store's. `delete()` therefore
    /// blocks until the read guards are released — by which point the edge
    /// is already durable, and its own edge cascade
    /// (`remove_rows_with_edges`, run under those write guards around the
    /// node's removal) will see and remove it. Both guards are
    /// held, not the payload store's alone, so the guarantee asks nothing of
    /// which guards a write removing a vector happens to take. This closes
    /// the race the previous version of this check left open (drop the read
    /// guard, THEN write the edge — a concurrent delete could interleave in
    /// between and land a dangling edge). Passing the guards down also
    /// avoids a second, nested `read()` of either store from inside the
    /// outer guard's scope: parking_lot's `RwLock` is not safely re-entrant
    /// once a writer is queued, so a nested read acquired on the same thread
    /// while a writer waits would deadlock.
    ///
    /// # Errors
    ///
    /// Returns `Error::NodeNotFound` if `source` or `target` is no stored
    /// node.
    fn validate_edge_endpoints_exist(nodes: &StoredNodes<'_>, edge: &GraphEdge) -> Result<()> {
        match [edge.source(), edge.target()]
            .into_iter()
            .find(|&node_id| !nodes.contains(node_id))
        {
            Some(missing) => Err(Error::NodeNotFound(missing)),
            None => Ok(()),
        }
    }

    /// Whether a node is stored under `node_id`: the id holds a vector (a
    /// node's embedding, a vector collection's row), a payload, or both —
    /// the test an edge's endpoints pass ([`add_edge`](Self::add_edge)), and
    /// on a graph the nodes [`get`](Self::get) reads, [`len`](Self::len)
    /// counts and [`all_ids`](Self::all_ids) lists.
    ///
    /// Storage, not visibility: a node whose TTL has passed is hidden from
    /// every read ([`get`](Self::get) and
    /// [`get_node_payload`](Self::get_node_payload) answer `None`) and is
    /// still stored until it is deleted, so its edges are no dangling edges.
    /// Nor is it a question about the payload: a node stored with an
    /// embedding and no payload is stored, while `get_node_payload` answers
    /// `None` for it.
    #[must_use]
    pub fn node_is_stored(&self, node_id: u64) -> bool {
        self.stored_nodes().contains(node_id)
    }

    /// Enforces referential integrity for an edge write.
    ///
    /// In schemaless mode (the default), only endpoint existence is checked
    /// (`Error::NodeNotFound`) — an edge to a node that was never created
    /// would otherwise be accepted into the edge store while its endpoint
    /// stays out of `all_node_ids()` and MATCH, which both read the
    /// collection's rows — on a graph its stored nodes, the union of the
    /// vector and payload stores (`RowUniverse`) — never the edge store
    /// (#1442). In strict mode it additionally verifies that the edge type /
    /// endpoint types satisfy the declared schema.
    ///
    /// `nodes` holds the caller's already-acquired storage read guards (see
    /// [`Self::validate_edge_endpoints_exist`]'s concurrency guarantee) and
    /// `schema` is the caller's [`Self::non_schemaless_graph_schema`]
    /// result — both resolved by the caller so this function never acquires
    /// a lock itself.
    ///
    /// # Errors
    ///
    /// Returns `Error::NodeNotFound` when `source` or `target` is no stored
    /// node, in both schema modes (issue #1470 — unified with the
    /// schemaless-only behavior described above; strict mode used to
    /// overload `Error::SchemaValidation` for this case, see the CHANGELOG
    /// entry for the next major version and issue #1442 for why it
    /// originally diverged). Returns `Error::SchemaValidation` in strict
    /// mode for an actual schema-shape violation once both endpoints are
    /// confirmed to exist: no `_labels` on an endpoint, or an edge-type /
    /// endpoint-type constraint violation.
    fn validate_edge_referential_integrity(
        nodes: &StoredNodes<'_>,
        schema: Option<&GraphSchema>,
        edge: &GraphEdge,
    ) -> Result<()> {
        let Some(schema) = schema else {
            return Self::validate_edge_endpoints_exist(nodes, edge);
        };

        let from_type = Self::endpoint_node_type(nodes, edge.source())?;
        let to_type = Self::endpoint_node_type(nodes, edge.target())?;
        schema.validate_edge_type(edge.label(), &from_type, &to_type)
    }

    /// Resolves the node type (first `_labels` entry) for a graph node,
    /// requiring the node to exist and carry a label (strict-mode helper).
    ///
    /// Takes the already-acquired storage guards by reference — see
    /// [`Self::validate_edge_endpoints_exist`]'s concurrency guarantee.
    ///
    /// # Errors
    ///
    /// Returns `Error::NodeNotFound` if no node is stored under `node_id`
    /// ([`StoredNodes::contains`]) — a genuinely missing endpoint, unified
    /// with the schemaless-mode contract (issue #1470; previously
    /// `Error::SchemaValidation`, see the CHANGELOG entry for the next major
    /// version). Returns `Error::SchemaValidation` if the node is stored but
    /// declares no `_labels` — its payload carries none, or it stores an
    /// embedding and no payload — an actual schema-shape violation, not a
    /// missing endpoint.
    fn endpoint_node_type(nodes: &StoredNodes<'_>, node_id: u64) -> Result<String> {
        if !nodes.contains(node_id) {
            return Err(Error::NodeNotFound(node_id));
        }
        let payload = nodes.payloads.retrieve(node_id)?;
        payload
            .as_ref()
            .map(extract_labels)
            .unwrap_or_default()
            .into_iter()
            .next()
            .ok_or_else(|| Error::SchemaValidation(format!("node {node_id} has no '_labels' type")))
    }

    /// Gets all edges from the collection's knowledge graph.
    ///
    /// Note: This iterates through all stored edges. For large graphs,
    /// consider using `get_edges_by_label` or `get_outgoing_edges` for
    /// more targeted queries.
    ///
    /// # Returns
    ///
    /// Vector of all edges in the graph (cloned).
    #[must_use]
    pub fn get_all_edges(&self) -> Vec<GraphEdge> {
        self.graph.edge_store.all_edges()
    }

    /// Gets edges filtered by label.
    ///
    /// # Arguments
    ///
    /// * `label` - The edge label (relationship type) to filter by
    ///
    /// # Returns
    ///
    /// Vector of edges with the specified label (cloned).
    #[must_use]
    pub fn get_edges_by_label(&self, label: &str) -> Vec<GraphEdge> {
        self.graph.edge_store.get_edges_by_label(label)
    }

    /// Gets outgoing edges from a specific node.
    ///
    /// # Arguments
    ///
    /// * `node_id` - The source node ID
    ///
    /// # Returns
    ///
    /// Vector of edges originating from the specified node (cloned).
    #[must_use]
    pub fn get_outgoing_edges(&self, node_id: u64) -> Vec<GraphEdge> {
        self.graph.edge_store.get_outgoing(node_id)
    }

    /// Gets incoming edges to a specific node.
    ///
    /// # Arguments
    ///
    /// * `node_id` - The target node ID
    ///
    /// # Returns
    ///
    /// Vector of edges pointing to the specified node (cloned).
    #[must_use]
    pub fn get_incoming_edges(&self, node_id: u64) -> Vec<GraphEdge> {
        self.graph.edge_store.get_incoming(node_id)
    }

    /// Gets at most `cap` outgoing edges from a node, plus the node's total
    /// outgoing degree — work and allocation O(cap), never O(degree), read
    /// consistently under one shard guard (#1820).
    ///
    /// # Arguments
    ///
    /// * `node_id` - The source node ID
    /// * `cap` - Maximum number of edges to resolve
    ///
    /// # Returns
    ///
    /// At most `cap` edges (cloned) and the node's total outgoing degree.
    #[must_use]
    pub fn get_outgoing_edges_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        self.graph.edge_store.get_outgoing_bounded(node_id, cap)
    }

    /// Gets at most `cap` incoming edges to a node, plus the node's total
    /// incoming degree — the mirror of [`Self::get_outgoing_edges_bounded`].
    ///
    /// # Arguments
    ///
    /// * `node_id` - The target node ID
    /// * `cap` - Maximum number of edges to resolve
    ///
    /// # Returns
    ///
    /// At most `cap` edges (cloned) and the node's total incoming degree.
    #[must_use]
    pub fn get_incoming_edges_bounded(&self, node_id: u64, cap: usize) -> (Vec<GraphEdge>, usize) {
        self.graph.edge_store.get_incoming_bounded(node_id, cap)
    }

    /// Gets the in-degree and out-degree of a node.
    ///
    /// Uses degree counters instead of materializing edge vectors for O(1) lookup.
    ///
    /// # Arguments
    ///
    /// * `node_id` - The node ID
    ///
    /// # Returns
    ///
    /// Tuple of (`in_degree`, `out_degree`).
    #[must_use]
    pub fn get_node_degree(&self, node_id: u64) -> (usize, usize) {
        let in_degree = self.graph.edge_store.incoming_degree(node_id);
        let out_degree = self.graph.edge_store.outgoing_degree(node_id);
        (in_degree, out_degree)
    }

    /// Removes an edge from the graph by ID.
    ///
    /// # Arguments
    ///
    /// * `edge_id` - The edge ID to remove
    ///
    /// # Returns
    ///
    /// `true` if the edge existed and was removed, `false` otherwise.
    ///
    /// A `false` does NOT mean "the edge didn't exist": it also covers a failed
    /// WAL append and an index desynchronisation, which are real failures. Use
    /// [`Self::remove_edge_detailed`] when the caller must not silently ignore
    /// those.
    #[must_use]
    pub fn remove_edge(&self, edge_id: u64) -> bool {
        self.remove_edge_detailed(edge_id).removed()
    }

    /// Removes an edge from the graph by ID, reporting WHY when it does not
    /// happen.
    ///
    /// Separates the one benign outcome (the edge was not there) from the two
    /// genuine failures this path can hit: the WAL refusing the remove — which
    /// leaves the store unmutated and durability broken — and an index
    /// desynchronisation inside the store.
    pub(crate) fn remove_edge_detailed(&self, edge_id: u64) -> EdgeRemoval {
        let _alive = match self.alive() {
            Ok(alive) => alive,
            Err(crate::Error::CollectionDropped(name)) => return EdgeRemoval::Dropped(name),
            Err(other) => return EdgeRemoval::Failed(other.to_string()),
        };
        // Cheap pre-check: a remove of a non-existent id must not create or
        // grow the WAL with junk tombstones (a racing remove between this
        // check and the append still replays as a harmless no-op).
        if !self.graph.edge_store.contains_edge(edge_id) {
            return EdgeRemoval::Absent;
        }
        // WAL-before-apply (crash durability): log the remove intent before
        // mutating the store. Fail-closed: if the WAL append fails we do NOT
        // mutate the store (no panic — matches the no-unwrap policy). The
        // failure is REPORTED rather than merely logged: the edge is still
        // there, and a caller that treats this as "already gone" would be
        // silently wrong. Unconditional for the same reason as add_edge; the
        // WAL lock spans append + apply.
        let mut edge_wal = self.graph.edge_wal_lock.lock();
        if let Err(e) = crate::collection::graph::edge_wal::wal_append_remove(
            &mut edge_wal,
            &crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path),
            edge_id,
        ) {
            tracing::error!("Edge WAL append remove failed for edge {edge_id}: {e}");
            return EdgeRemoval::Failed(format!(
                "write-ahead log refused the removal of edge {edge_id}: {e}; the edge was left in \
                 place"
            ));
        }

        // Atomic check-and-remove — no TOCTOU race.
        let outcome = self.graph.edge_store.remove_edge_detailed(edge_id);
        if outcome.removed() {
            self.generations
                .write_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        outcome
    }

    /// Test-only fault injection: makes the edge write-ahead log impossible to
    /// append to, by replacing its path with a directory (opening a directory
    /// for writing fails with `EISDIR` on every Unix, including as root — a
    /// read-only `chmod` would not).
    ///
    /// This is the failure mode a full disk or a revoked permission produces:
    /// the edge is perfectly healthy and listed, but the removal cannot be
    /// made durable, so the store is deliberately left unmutated.
    #[cfg(all(test, feature = "persistence"))]
    pub(crate) fn break_edge_wal_for_test(&self) -> std::io::Result<()> {
        let path = crate::collection::graph::edge_wal::wal_path_for_edges(&self.storage.path);
        if path.is_file() {
            std::fs::remove_file(&path)?;
        }
        std::fs::create_dir_all(&path)
    }

    /// Returns the total number of edges in the graph.
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.graph.edge_store.len()
    }

    /// Returns the highest edge id in the graph, if any (no edge cloning).
    pub(crate) fn max_edge_id(&self) -> Option<u64> {
        self.graph.edge_store.max_edge_id()
    }

    /// Returns `true` when an edge with `edge_id` exists.
    pub(crate) fn edge_exists(&self, edge_id: u64) -> bool {
        self.graph.edge_store.contains_edge(edge_id)
    }

    /// Returns the edge with `edge_id`, if any.
    ///
    /// `edge_exists` above answers whether the id is taken; this answers BY
    /// WHAT. The agent layer derives relation edge ids from `(source, target,
    /// label)`, so a taken id is either the very relation being written — the
    /// idempotent case — or a hash collision, and only the edge itself tells
    /// the two apart.
    pub(crate) fn get_edge(&self, edge_id: u64) -> Option<GraphEdge> {
        self.graph.edge_store.get_edge(edge_id)
    }

    // -------------------------------------------------------------------------
    // Graph schema
    // -------------------------------------------------------------------------

    /// Returns the graph schema stored in the collection config, if any.
    #[must_use]
    pub fn graph_schema(&self) -> Option<GraphSchema> {
        self.storage.config.read().graph_schema.clone()
    }

    /// Returns `true` if this graph collection stores node embeddings.
    #[must_use]
    pub fn has_embeddings(&self) -> bool {
        self.storage.config.read().embedding_dimension.is_some()
    }

    // -------------------------------------------------------------------------
    // Node payload (graph node properties)
    // -------------------------------------------------------------------------

    /// Retrieves the JSON payload for a graph node.
    ///
    /// A TTL-expired node the sweep has not removed yet reads `None`, as
    /// [`get`](Self::get) and every search read it (`collection/expiry.rs`).
    /// Whether a node is stored at all is [`node_is_stored`](Self::node_is_stored).
    ///
    /// # Errors
    ///
    /// Returns an error if retrieval fails.
    pub fn get_node_payload(&self, node_id: u64) -> Result<Option<serde_json::Value>> {
        let payload = self.storage.payload_storage.read().retrieve(node_id)?;
        Ok(payload.filter(|payload| !is_payload_expired(Some(payload), now_unix_secs())))
    }

    // -------------------------------------------------------------------------
    // Graph traversal with TraversalConfig
    // -------------------------------------------------------------------------

    /// Times a traversal and records its duration/result count on the edge
    /// store's traversal metrics.
    fn with_traversal_metrics(
        &self,
        traverse: impl FnOnce() -> Vec<TraversalResult>,
    ) -> Vec<TraversalResult> {
        let start = std::time::Instant::now();
        let results = traverse();
        self.graph
            .edge_store
            .metrics()
            .record_traversal(start.elapsed(), results.len() as u64);
        results
    }

    /// BFS traversal using the core `concurrent_bfs_stream` iterator.
    ///
    /// Wraps [`Self::traverse_bfs_config_inner`] with traversal metrics timing.
    #[must_use]
    pub fn traverse_bfs_config(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Vec<TraversalResult> {
        self.with_traversal_metrics(|| self.traverse_bfs_config_inner(source_id, config))
    }

    /// Inner BFS traversal without metrics (see [`Self::traverse_bfs_config`]).
    #[must_use]
    fn traverse_bfs_config_inner(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Vec<TraversalResult> {
        use crate::collection::graph::{concurrent_bfs_stream, StreamingConfig, MAX_VISITED_SIZE};

        // Issue #905 debounce: the CSR snapshot is read only when it is
        // authoritative — no write pending and no rebuild replacing it —
        // and a rebuild is paid for only once enough writes have
        // accumulated. While the snapshot is stale below the threshold, or
        // another thread is rebuilding it, we serve from the per-shard
        // streaming path instead: correct results, no stale data.
        if let Some(snapshot) = self.graph.edge_store.authoritative_csr() {
            // Guard: only use the CSR path when the snapshot has been populated
            // (node_count > 0). An empty snapshot means no edges have been
            // ingested yet, so we fall through to the per-shard streaming BFS.
            if snapshot.node_count() > 0 {
                return crate::collection::graph::bfs_traverse_csr(&snapshot, source_id, config);
            }
        }

        // Fallback: streaming BFS via per-shard locks (also the correctness
        // path while the CSR rebuild is debounced). The stream yields every
        // depth from 1, so it takes no limit of its own: one would count the
        // nodes above `min_depth` and stop before the deeper results the CSR
        // path returns. The stream is lazy, so the `take` after the filter
        // still ends the walk once `limit` results qualify.
        let streaming = StreamingConfig {
            max_depth: config.max_depth,
            rel_types: config.rel_types.clone(),
            limit: None,
            max_visited_size: MAX_VISITED_SIZE,
            deadline: config.deadline,
        };
        concurrent_bfs_stream(&self.graph.edge_store, source_id, streaming)
            .filter(|result| result.depth >= config.min_depth)
            .take(config.limit)
            .collect()
    }

    /// DFS traversal (iterative) using `TraversalConfig`.
    ///
    /// Wraps [`Self::traverse_dfs_config_inner`] with traversal metrics timing.
    #[must_use]
    pub fn traverse_dfs_config(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Vec<TraversalResult> {
        self.with_traversal_metrics(|| self.traverse_dfs_config_inner(source_id, config))
    }

    /// Inner DFS traversal without metrics (see [`Self::traverse_dfs_config`]).
    ///
    /// Runs the loop [`crate::collection::graph::dfs_traverse`] runs on a
    /// standalone `EdgeStore`, over this collection's sharded edge store.
    #[must_use]
    fn traverse_dfs_config_inner(
        &self,
        source_id: u64,
        config: &TraversalConfig,
    ) -> Vec<TraversalResult> {
        crate::collection::graph::dfs_traverse_with(source_id, config, |node| {
            self.graph.edge_store.get_outgoing(node)
        })
    }

    /// Parallel BFS traversal from multiple start nodes using rayon.
    ///
    /// When `start_nodes` exceeds the parallel threshold (100), rayon distributes
    /// independent per-start-node BFS traversals across CPU cores. Below the
    /// threshold, falls back to sequential execution.
    ///
    /// Results are deduplicated by path signature, filtered to
    /// `config.min_depth`, then truncated to `config.limit`, so `limit` counts
    /// results only: the traverser also emits each start node at depth 0, and
    /// is given one extra slot per start node for them.
    #[must_use]
    pub fn traverse_bfs_parallel(
        &self,
        start_nodes: &[u64],
        config: &TraversalConfig,
    ) -> Vec<TraversalResult> {
        use crate::collection::search::query::parallel_traversal::{
            ParallelConfig, ParallelTraverser,
        };

        let par_config = ParallelConfig::new()
            .with_max_depth(config.max_depth)
            .with_limit(config.limit.saturating_add(start_nodes.len()));

        let traverser = ParallelTraverser::with_config(par_config);
        let edge_store = &self.graph.edge_store;

        let rel_types = &config.rel_types;
        let adjacency = |node: u64| -> Vec<(u64, u64)> {
            edge_store
                .get_outgoing(node)
                .into_iter()
                .filter(|e| rel_types.is_empty() || rel_types.contains(&e.label().to_string()))
                .map(|e| (e.target(), e.id()))
                .collect()
        };

        let (results, _stats) = traverser.bfs_parallel(start_nodes, adjacency);

        results
            .into_iter()
            .filter(|r| r.depth >= config.min_depth)
            .take(config.limit)
            .map(|r| TraversalResult::new(r.end_node, r.path, r.depth))
            .collect()
    }

    // -------------------------------------------------------------------------
    // Embedding search on graph nodes
    // -------------------------------------------------------------------------

    /// Searches for similar graph nodes by embedding vector.
    ///
    /// Only available if `has_embeddings()` returns `true`.
    ///
    /// # Errors
    ///
    /// Returns `Error::SearchNotSupported` (`VELES-015`) if no embeddings are
    /// configured, or `Error::DimensionMismatch` if the query dimension is
    /// wrong.
    pub fn search_by_embedding(&self, query: &[f32], k: usize) -> Result<Vec<SearchResult>> {
        let metric = self.check_embedding_query(query)?;
        // Not `VectorIndex::search`: it pins `Balanced` and so ignores `[search]` (#2430).
        let hits =
            self.search_merging_pending(query, k, metric, PendingRestriction::NONE, |n| {
                self.storage
                    .index
                    .search_with_quality(query, n, self.runtime_search_quality())
            })?;
        let mut results = self.hydrate_embedding_hits(&hits);
        crate::collection::search::tag_vector_component_scores(&mut results);
        Ok(results)
    }

    /// Checks `query` as every search entry point checks a query vector
    /// ([`QueryVectorTarget::check_len`](crate::velesql::QueryVectorTarget::check_len)):
    /// a graph without embeddings stores no vector to compare it with
    /// (`VELES-015`), and one with embeddings compares only a query of their
    /// dimension (`VELES-004`). Returns the metric they are compared with.
    fn check_embedding_query(&self, query: &[f32]) -> Result<DistanceMetric> {
        let config = self.storage.config.read();
        config.query_vector_target().check_len(query.len())?;
        Ok(config.metric)
    }

    /// Hydrates embedding hits whose vector is still stored, in hit order,
    /// skipping a TTL-expired node the sweep has not removed yet — as
    /// [`get`](crate::collection::GraphCollection::get) and every vector
    /// search do (`collection/expiry.rs`).
    fn hydrate_embedding_hits(&self, hits: &[ScoredResult]) -> Vec<SearchResult> {
        self.first_rows(
            hits.iter().map(|hit| (hit.id, hit.score)),
            hits.len(),
            RowUniverse::Vectors,
        )
    }
}
