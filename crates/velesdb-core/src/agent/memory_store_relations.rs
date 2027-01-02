//! The relations between the memories of one store: the edges of its graph,
//! read behind the read gate, without those whose far end a TTL expired.

use crate::agent::error::AgentMemoryError;
use crate::agent::BoundedRelations;
use crate::collection::graph::GraphEdge;
use crate::collection::Collection;
use crate::observer::QueryOperationKind;

use super::{collection_result, MemoryStore};

/// Which edges of a memory a relation read returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::agent) enum Side {
    /// Those it points from: the far end is their target.
    Outgoing,
    /// Those that point at it: the far end is their source.
    Incoming,
}

impl Side {
    fn far_end(self, edge: &GraphEdge) -> u64 {
        match self {
            Self::Outgoing => edge.target(),
            Self::Incoming => edge.source(),
        }
    }
}

impl MemoryStore {
    /// Adds a durable relation edge between two live memories, and returns
    /// its id.
    ///
    /// # Errors
    ///
    /// `NotFound` when either endpoint is missing or expired, or
    /// `CollectionError` when the edge write fails.
    pub(in crate::agent) fn relate(
        &self,
        from_id: u64,
        to_id: u64,
        rel_type: &str,
        properties: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<u64, AgentMemoryError> {
        let collection = self.collection()?;
        for id in [from_id, to_id] {
            // `get` reads no row a TTL expired.
            let read = collection_result(collection.get(&[id]))?;
            if read.iter().flatten().next().is_none() {
                return Err(self.not_found(id));
            }
        }
        let edge_id = add_relation_edge(&collection, (from_id, to_id), rel_type, properties)?;
        // Close the check-then-add window: an endpoint deleted concurrently
        // (its cascade may have run before our edge landed) must not leave a
        // dangling, WAL-durable edge behind.
        verify_relation_endpoints(&collection, edge_id, (from_id, to_id))?;
        Ok(edge_id)
    }

    /// The relations of memory `id` on one side.
    ///
    /// # Errors
    ///
    /// The refusal of the read gate, and `CollectionError` when the
    /// collection cannot be read.
    pub(in crate::agent) fn relations(
        &self,
        id: u64,
        side: Side,
    ) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        let collection = self.graph()?;
        let edges = match side {
            Side::Outgoing => collection.get_outgoing_edges(id),
            Side::Incoming => collection.get_incoming_edges(id),
        };
        without_expired_far_ends(&collection, edges, side)
    }

    /// At most `cap` relations of memory `id` on one side, and whether it has
    /// more: work and allocation in O(cap), never O(degree) (#1820).
    ///
    /// The edges whose far end expired are dropped from those read, and no
    /// other is read in their place, because the bound is the contract.
    /// `truncated` compares `cap` with the degree stored, read under the same
    /// guard as the edges.
    ///
    /// # Errors
    ///
    /// As [`Self::relations`].
    pub(in crate::agent) fn relations_bounded(
        &self,
        id: u64,
        side: Side,
        cap: usize,
    ) -> Result<BoundedRelations, AgentMemoryError> {
        let collection = self.graph()?;
        let (edges, total) = match side {
            Side::Outgoing => collection.get_outgoing_edges_bounded(id, cap),
            Side::Incoming => collection.get_incoming_edges_bounded(id, cap),
        };
        Ok(BoundedRelations {
            edges: without_expired_far_ends(&collection, edges, side)?,
            truncated: total > cap,
        })
    }

    /// Removes a relation edge; `true` when there was one.
    ///
    /// # Errors
    ///
    /// `CollectionError` when the removal failed, which leaves the edge.
    pub(in crate::agent) fn unrelate(&self, edge_id: u64) -> Result<bool, AgentMemoryError> {
        collection_result(self.collection()?.try_remove_edge(edge_id))
    }

    /// The collection, for a read of its graph the gate allows.
    pub(in crate::agent) fn graph(&self) -> Result<Collection, AgentMemoryError> {
        self.gate(QueryOperationKind::GraphTraversal, "memory relation reads")?;
        self.collection()
    }
}

/// `edges` without those whose far end a TTL expired: the near one is the
/// memory the caller named.
fn without_expired_far_ends(
    collection: &Collection,
    mut edges: Vec<GraphEdge>,
    side: Side,
) -> Result<Vec<GraphEdge>, AgentMemoryError> {
    let far_ends: Vec<u64> = edges.iter().map(|edge| side.far_end(edge)).collect();
    let expired = collection_result(collection.expired_among(&far_ends))?;
    if !expired.is_empty() {
        edges.retain(|edge| !expired.contains(&side.far_end(edge)));
    }
    Ok(edges)
}

/// Decides what an edge already sitting on the derived id MEANS.
///
/// Two cases, and they must not be confused. The same triple is this call's
/// idempotent answer — return the id that is already there. A different triple
/// is a 64-bit FNV-1a collision, and it is REPORTED rather than absorbed:
/// returning the colliding edge's id would answer a relation nobody asked for,
/// and dropping the write would lose one. A named failure beats both.
fn resolve_existing_edge(
    existing: &crate::collection::graph::GraphEdge,
    edge_id: u64,
    endpoints: (u64, u64),
    rel_type: &str,
) -> Result<u64, AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    if existing.source() == from_id && existing.target() == to_id && existing.label() == rel_type {
        return Ok(edge_id);
    }
    Err(AgentMemoryError::CollectionError(format!(
        "edge id {edge_id} derived from ({from_id}, {rel_type}, {to_id}) is already held by \
         ({}, {}, {}) — a hash collision, not a duplicate relation",
        existing.source(),
        existing.label(),
        existing.target(),
    )))
}

/// Adds a relation edge between two memory points, deriving its id from the
/// triple with [`crate::wire::hash_edge_id`] — the derivation `VelesQL` DML
/// (`database/dml_executor.rs`) and the WASM engine (`graph_store.rs`) already
/// use, so one logical edge carries one id in every `VelesDB` engine.
///
/// **That derivation IS the idempotence `relate` publishes.** The same
/// `(from, relation, to)` computes the same id, and the edge store already
/// refuses a duplicate id inside the `edge_ids` write guard it holds across
/// its whole check-and-insert. So there is no scan of the source node's
/// out-edges, no second index to maintain, and — decisively — no window
/// between a lookup and the write: the atomicity is the one the store already
/// guarantees. A per-call scan could not have been made atomic here at all,
/// since nothing in this module can hold the store's locks.
///
/// # Errors
///
/// Returns `NotFound` when an endpoint was deleted concurrently, and
/// `CollectionError` when the derived id is already held by a DIFFERENT
/// triple — see [`resolve_existing_edge`].
pub(super) fn add_relation_edge(
    collection: &Collection,
    endpoints: (u64, u64),
    rel_type: &str,
    properties: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<u64, AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    let edge_id = crate::wire::hash_edge_id(from_id, to_id, rel_type);
    // Already there: answer with the same id and write nothing — not even a
    // WAL entry for an edge the store would refuse a line later.
    if let Some(existing) = collection.get_edge(edge_id) {
        return resolve_existing_edge(&existing, edge_id, endpoints, rel_type);
    }
    let mut edge = collection_result(crate::collection::graph::GraphEdge::new(
        edge_id, from_id, to_id, rel_type,
    ))?;
    if let Some(props) = properties {
        let map: std::collections::HashMap<String, serde_json::Value> =
            props.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        edge = edge.with_properties(map);
    }
    match collection.add_edge(edge) {
        Ok(()) => Ok(edge_id),
        // A concurrent writer won the insert between the read above and this
        // one. Whoever won holds the SAME derived id, so re-read and let the
        // triple decide — that is what makes two simultaneous identical
        // `relate` calls both answer the one edge instead of writing two.
        Err(crate::error::Error::EdgeExists(_)) => collection.get_edge(edge_id).map_or_else(
            // Removed again between the refusal and this read: nothing was
            // written and nothing survives, the same outcome as an endpoint
            // deleted mid-write.
            || {
                Err(AgentMemoryError::NotFound(format!(
                    "the relation ({from_id}, {rel_type}, {to_id}) was removed while being written"
                )))
            },
            |existing| resolve_existing_edge(&existing, edge_id, endpoints, rel_type),
        ),
        // The endpoint was deleted between `ensure_live` and this write
        // (the same check-then-add race `verify_relation_endpoints`
        // compensates for after a successful write) — surface the same
        // `NotFound` contract, not a generic `CollectionError`/Internal.
        Err(crate::error::Error::NodeNotFound(id)) => Err(AgentMemoryError::NotFound(format!(
            "a relation endpoint ({id}) was deleted concurrently"
        ))),
        Err(e) => Err(AgentMemoryError::CollectionError(e.to_string())),
    }
}

/// Compensates the `relate()` check-then-add window: when an endpoint was
/// deleted between `ensure_live` and the edge write, the cascade may have
/// already run — remove the freshly written edge instead of leaving it
/// dangling forever.
fn verify_relation_endpoints(
    collection: &Collection,
    edge_id: u64,
    endpoints: (u64, u64),
) -> Result<(), AgentMemoryError> {
    let (from_id, to_id) = endpoints;
    let alive = collection_result(collection.get(&[from_id, to_id]))
        .map(|read| read.iter().flatten().count() == 2);
    if matches!(alive, Ok(true)) {
        return Ok(());
    }
    if let Err(e) = collection.try_remove_edge(edge_id) {
        tracing::warn!("edge {edge_id} is left without one of its endpoints: {e}");
    }
    alive?;
    Err(AgentMemoryError::NotFound(format!(
        "a relation endpoint ({from_id} or {to_id}) was deleted concurrently"
    )))
}
