//! The relations of semantic memory, a child module of `semantic_memory.rs`
//! for its size. Each read asks the database's read gate first.

use super::super::error::AgentMemoryError;
use super::super::memory_store::Side;
use super::super::BoundedRelations;
use super::SemanticMemory;
use crate::collection::graph::GraphEdge;

impl SemanticMemory {
    /// Returns the outgoing relations of a fact (edges it points from).
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations(&self, id: u64) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        self.store.relations(id, Side::Outgoing)
    }

    /// Returns the incoming relations of a fact (edges pointing at it).
    ///
    /// The mirror of [`Self::relations`]: edges whose *source* is TTL-expired
    /// are filtered out.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn incoming_relations(&self, id: u64) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        self.store.relations(id, Side::Incoming)
    }

    /// Returns at most `cap` outgoing relations of a fact, plus whether its
    /// total degree exceeded the scan — work and transient allocation
    /// O(cap), never O(degree) (#1820).
    ///
    /// Prefer this over [`Self::relations`] wherever the caller keeps only a
    /// bounded prefix: on a super-node (an entity hub mentioned by thousands
    /// of facts) the unbounded accessor materializes the whole degree before
    /// the caller's own cap can apply.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations_bounded(
        &self,
        id: u64,
        cap: usize,
    ) -> Result<BoundedRelations, AgentMemoryError> {
        self.store.relations_bounded(id, Side::Outgoing, cap)
    }

    /// Returns at most `cap` incoming relations of a fact, plus whether its
    /// total incoming degree exceeded the scan — the mirror of
    /// [`Self::relations_bounded`].
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn incoming_relations_bounded(
        &self,
        id: u64,
        cap: usize,
    ) -> Result<BoundedRelations, AgentMemoryError> {
        self.store.relations_bounded(id, Side::Incoming, cap)
    }
}
