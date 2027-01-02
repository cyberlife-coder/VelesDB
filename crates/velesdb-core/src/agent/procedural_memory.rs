//! Procedural Memory - Learned patterns storage (US-004)
//!
//! Stores action sequences and learned procedures with confidence scoring.
//! Supports pattern matching by similarity and reinforcement learning.
//! Includes extensible reinforcement strategies for adaptive confidence updates.

// Reason: Numeric casts in procedural memory are intentional:
// - u64->i64 casts for timestamps (SystemTime::elapsed returns u64, DB uses i64)
// - i64->u64 casts for display purposes (timestamps are always positive)
// - f64->f32 casts for confidence scores (f32 precision sufficient, values clamped to 0.0-1.0)
// - All timestamp values are bounded by reasonable time ranges
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_truncation)]

use serde_json::{json, Value};
use std::sync::Arc;

use super::error::AgentMemoryError;
use super::memory_store::{
    attach_expiry, collection_result, expiry_after, MemoryStore, OnMissing, Side,
};
use super::reinforcement::{
    power_law_decay, FixedRate, ReinforcementContext, ReinforcementStrategy,
};
use super::BoundedRelations;
use crate::collection::graph::GraphEdge;
use crate::collection::{RowSelection, UnreadRow};
use crate::expiry::now_unix_secs;
use crate::{Database, Point};

struct ProcedureState {
    confidence: f32,
    usage_count: u64,
    created_at: i64,
    last_used_at: i64,
    success_count: u64,
    failure_count: u64,
}

impl ProcedureState {
    fn build_reinforcement_context(&self, now: i64) -> ReinforcementContext {
        let total_uses = self.success_count + self.failure_count;
        let success_rate = if total_uses > 0 {
            self.success_count as f32 / total_uses as f32
        } else {
            0.5
        };
        let mut custom = std::collections::HashMap::new();
        custom.insert("success_count".to_string(), self.success_count as f64);
        custom.insert("failure_count".to_string(), self.failure_count as f64);
        ReinforcementContext {
            usage_count: self.usage_count,
            created_at: self.created_at as u64,
            last_used: self.last_used_at as u64,
            current_time: now as u64,
            recent_success_rate: Some(success_rate),
            custom,
        }
    }
}

/// A procedure match result returned by [`ProceduralMemory::recall`].
#[derive(Debug, Clone)]
pub struct ProcedureMatch {
    /// Unique identifier for the procedure.
    pub id: u64,
    /// Human-readable name for the procedure.
    pub name: String,
    /// Ordered sequence of steps that constitute the procedure.
    pub steps: Vec<String>,
    /// Confidence score of this procedure (0.0 - 1.0).
    pub confidence: f32,
    /// Similarity score from the vector search.
    pub score: f32,
}

/// Procedural memory for storing learned action sequences with confidence scoring.
///
/// Stores procedures as embedding vectors with associated metadata.
/// Supports confidence-based recall, reinforcement learning, and TTL expiration.
///
/// ### ACT-R activation decay
///
/// When built with [`with_activation_decay`](Self::with_activation_decay), the
/// confidence returned by [`recall`](Self::recall) is modulated by the ACT-R
/// base-level power-law formula: `c × max(1, t_days)^(-d)` where `d` is the
/// decay exponent (Anderson 1996, default ≈ 0.5).  The stored value is
/// unchanged — decay is applied read-only at retrieval time.
///
/// A procedure is a row of the collection [`Self::collection_name`], and its
/// expiry a field of that row: two views of one database, or a `VelesQL`
/// statement over the collection, see the same procedures.
pub struct ProceduralMemory {
    pub(super) store: MemoryStore,
    reinforcement_strategy: Arc<dyn ReinforcementStrategy>,
    /// ACT-R decay exponent `d` for passive confidence decay at recall time.
    /// `None` disables decay (default — backward-compatible behaviour).
    activation_decay_exponent: Option<f32>,
}

impl ProceduralMemory {
    pub(super) const COLLECTION_NAME: &'static str = "_procedural_memory";

    /// Returns the name of the underlying `VelesDB` collection.
    #[must_use]
    pub fn collection_name(&self) -> &str {
        self.store.name()
    }

    /// Returns the embedding dimension for this collection.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.store.dimension()
    }

    /// Creates or opens procedural memory.
    ///
    /// # Errors
    ///
    /// Returns an error when collection creation/opening fails or dimensions mismatch.
    pub fn new_from_db(db: Arc<Database>, dimension: usize) -> Result<Self, AgentMemoryError> {
        Self::open(db, dimension, OnMissing::Create)
    }

    /// Opens the collection, creating or refusing it when absent as
    /// `on_missing` says.
    pub(super) fn open(
        db: Arc<Database>,
        dimension: usize,
        on_missing: OnMissing,
    ) -> Result<Self, AgentMemoryError> {
        let store = MemoryStore::open(db, Self::COLLECTION_NAME, dimension, on_missing, &[])?;
        Ok(Self {
            store,
            reinforcement_strategy: Arc::new(FixedRate::default()),
            activation_decay_exponent: None,
        })
    }

    /// Overrides the default reinforcement strategy with a custom implementation.
    #[must_use]
    pub fn with_reinforcement_strategy(mut self, strategy: Arc<dyn ReinforcementStrategy>) -> Self {
        self.reinforcement_strategy = strategy;
        self
    }

    /// Enables ACT-R base-level activation decay at recall time.
    ///
    /// When set, the confidence returned by [`recall`](Self::recall) is
    /// multiplied by `max(1, t_days)^(-decay_exponent)` where `t_days` is the
    /// number of days since the procedure was last reinforced.
    ///
    /// The stored confidence is **not** modified — decay is applied read-only.
    /// ACT-R recommends `decay_exponent ≈ 0.5` (Anderson 1996).
    #[must_use]
    pub fn with_activation_decay(mut self, decay_exponent: f32) -> Self {
        self.activation_decay_exponent = Some(decay_exponent.clamp(0.0, 2.0));
        self
    }

    /// Learns a procedure and stores it in memory.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid, the collection is
    /// unavailable, or persistence fails.
    pub fn learn(
        &self,
        procedure_id: u64,
        name: &str,
        steps: &[String],
        embedding: Option<&[f32]>,
        confidence: f32,
    ) -> Result<(), AgentMemoryError> {
        self.learn_internal(procedure_id, name, steps, embedding, confidence, None)
    }

    /// Shared store path: stores the procedure, with its expiry (epoch
    /// seconds) when it has one.
    fn learn_internal(
        &self,
        procedure_id: u64,
        name: &str,
        steps: &[String],
        embedding: Option<&[f32]>,
        confidence: f32,
        expires_at: Option<u64>,
    ) -> Result<(), AgentMemoryError> {
        let vector = self.store.vector_of(embedding)?;
        let now = now_unix_secs();
        let mut payload = json!({
            "name": name,
            "steps": steps,
            "confidence": confidence,
            "usage_count": 0,
            "created_at": now,
            "last_used_at": now,
            "success_count": 0,
            "failure_count": 0
        });
        attach_expiry(&mut payload, expires_at);
        let procedure = Point::new(procedure_id, vector, Some(payload));
        collection_result(self.store.collection()?.upsert([procedure]))
    }

    /// Learns a procedure and assigns a TTL for auto-expiration.
    ///
    /// A `ttl_seconds` of `0` means "expire immediately": the procedure is
    /// eagerly removed (and any pre-existing point for `procedure_id` deleted),
    /// harmonising the behaviour with `SemanticMemory::store_with_ttl`. The
    /// embedding is still dimension-validated so callers get the same error
    /// contract as a real learn.
    ///
    /// The expiry is stored in the procedure, under the reserved
    /// `_veles_expires_at` payload field (epoch seconds).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::learn`].
    pub fn learn_with_ttl(
        &self,
        procedure_id: u64,
        name: &str,
        steps: &[String],
        embedding: Option<&[f32]>,
        confidence: f32,
        ttl_seconds: u64,
    ) -> Result<(), AgentMemoryError> {
        if ttl_seconds == 0 {
            self.store.vector_of(embedding)?;
            return self.delete(procedure_id);
        }
        let expires_at = Some(expiry_after(ttl_seconds));
        self.learn_internal(procedure_id, name, steps, embedding, confidence, expires_at)
    }

    /// Sets when a procedure expires: `ttl_seconds` from now, whatever it
    /// was. 0 expires it at once.
    ///
    /// The expiry is stored in the procedure, under the reserved
    /// `_veles_expires_at` payload field, and nothing else of it changes.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when no live procedure has this id, or
    /// `CollectionError` when the write fails.
    pub fn set_ttl(&self, procedure_id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.store.set_ttl(procedure_id, ttl_seconds)
    }

    /// Relates two live procedures with a typed, durable graph edge (e.g.
    /// `DEPENDS_ON`, `REFINES`); see `SemanticMemory::relate` for semantics.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when either endpoint is missing or expired, or
    /// `CollectionError` when the edge write fails.
    pub fn relate(
        &self,
        from_id: u64,
        to_id: u64,
        rel_type: &str,
        properties: Option<&serde_json::Map<String, Value>>,
    ) -> Result<u64, AgentMemoryError> {
        self.store.relate(from_id, to_id, rel_type, properties)
    }

    /// Returns the outgoing relations of a procedure.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations(&self, id: u64) -> Result<Vec<GraphEdge>, AgentMemoryError> {
        self.store.relations(id, Side::Outgoing)
    }

    /// Returns the incoming relations of a procedure (edges pointing at it).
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

    /// Returns at most `cap` outgoing relations of a procedure, plus whether
    /// its total degree exceeded the scan — work and transient allocation
    /// O(cap), never O(degree) (#1820).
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

    /// Returns at most `cap` incoming relations of a procedure, plus whether
    /// its total incoming degree exceeded the scan — the mirror of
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

    /// Removes a relation edge created by [`Self::relate`].
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn unrelate(&self, edge_id: u64) -> Result<bool, AgentMemoryError> {
        self.store.unrelate(edge_id)
    }

    /// Recalls matching procedures by vector similarity.
    ///
    /// When ACT-R activation decay is configured via
    /// [`with_activation_decay`](Self::with_activation_decay), the returned
    /// `confidence` reflects power-law decay since last use without modifying
    /// the stored value.
    ///
    /// # Errors
    ///
    /// Returns an error when embedding dimension is invalid, collection access fails,
    /// or vector search fails, and
    /// [`AgentMemoryError::DatabaseError`] (`GuardRail` / `Capacity`) when `k`
    /// is above the `Database`'s `search.max_results`.
    pub fn recall(
        &self,
        query_embedding: &[f32],
        k: usize,
        min_confidence: f32,
    ) -> Result<Vec<ProcedureMatch>, AgentMemoryError> {
        let results = self.store.search(query_embedding, k, None)?;

        let now_secs = now_unix_secs();
        Ok(results
            .into_iter()
            .filter_map(|r| {
                let mut pm = procedure_match(r.point.id, r.point.payload.as_ref(), r.score)?;
                if let Some(exponent) = self.activation_decay_exponent {
                    let last_used = r
                        .point
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("last_used_at"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let elapsed_secs = (now_secs as i64).saturating_sub(last_used).max(0) as u64;
                    pm.confidence = power_law_decay(pm.confidence, elapsed_secs, exponent);
                }
                if pm.confidence < min_confidence {
                    return None;
                }
                Some(pm)
            })
            .collect())
    }

    /// Reinforces a stored procedure using the configured strategy.
    ///
    /// # Errors
    ///
    /// Returns [`AgentMemoryError::NotFound`] when the id is unknown or expired.
    /// Returns other errors when collection access or persistence fails.
    pub fn reinforce(&self, procedure_id: u64, success: bool) -> Result<(), AgentMemoryError> {
        self.reinforce_with_strategy(procedure_id, success, &*self.reinforcement_strategy)
    }

    /// Reinforces a stored procedure using a custom strategy.
    ///
    /// `strategy` is called with no lock held, so it may use the database.
    /// When another write changes the procedure while it runs, what it
    /// answered is dropped and it is called again on the procedure as that
    /// write left it: two reinforcements made at once both count. There is no
    /// limit to those calls. A strategy that writes the procedure it is asked
    /// about changes it each time, and the call never returns.
    ///
    /// # Errors
    ///
    /// Returns [`AgentMemoryError::NotFound`] when the id is unknown or expired.
    /// Returns other errors when collection access or persistence fails.
    pub fn reinforce_with_strategy(
        &self,
        procedure_id: u64,
        success: bool,
        strategy: &dyn ReinforcementStrategy,
    ) -> Result<(), AgentMemoryError> {
        self.store.recompute(procedure_id, |stored| {
            Self::reinforced(stored, success, strategy)
        })
    }

    /// The payload of a procedure once reinforced: the `stored` one, with its
    /// confidence and its counts of use changed. Every other field, the
    /// durable TTL included, is as it was.
    fn reinforced(
        stored: Option<&Value>,
        success: bool,
        strategy: &dyn ReinforcementStrategy,
    ) -> Result<Value, AgentMemoryError> {
        let stored = stored
            .ok_or_else(|| AgentMemoryError::CollectionError("Missing payload".to_string()))?;
        let Value::Object(fields) = stored else {
            return Err(AgentMemoryError::CollectionError(
                "the payload of the procedure is not an object: it has no confidence to change"
                    .to_string(),
            ));
        };
        let state = Self::extract_procedure_state(stored);
        let now = now_unix_secs() as i64;

        let context = state.build_reinforcement_context(now);
        let new_confidence = strategy.update_confidence(state.confidence, success, &context);
        let (new_success, new_failure) = if success {
            (state.success_count + 1, state.failure_count)
        } else {
            (state.success_count, state.failure_count + 1)
        };

        let mut payload = fields.clone();
        let changed = [
            ("confidence", json!(new_confidence)),
            ("usage_count", json!(state.usage_count + 1)),
            ("last_used_at", json!(now)),
            ("success_count", json!(new_success)),
            ("failure_count", json!(new_failure)),
        ];
        payload.extend(changed.map(|(field, value)| (field.to_string(), value)));
        Ok(Value::Object(payload))
    }

    fn extract_procedure_state(payload: &Value) -> ProcedureState {
        ProcedureState {
            confidence: payload
                .get("confidence")
                .and_then(Value::as_f64)
                .unwrap_or(0.5) as f32,
            usage_count: payload
                .get("usage_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            created_at: payload
                .get("created_at")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            last_used_at: payload
                .get("last_used_at")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            success_count: payload
                .get("success_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            failure_count: payload
                .get("failure_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        }
    }

    /// Lists all live (non-expired) procedures, by id.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn list_all(&self) -> Result<Vec<ProcedureMatch>, AgentMemoryError> {
        let collection = self.store.select("procedural memory list_all")?;
        let rows = collection.live_payloads(&collection.all_ids()).into_iter();
        let procedures = rows.filter_map(|(id, row)| procedure_match(id, row.as_ref(), 0.0));
        Ok(procedures.collect())
    }

    /// Deletes the procedures whose confidence is below `min_confidence`, and
    /// returns how many. Each is judged as it is when it is deleted: one
    /// reinforced meanwhile stays. A row that is no procedure
    /// ([`Self::list_all`] leaves it out) stays too.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or deletion fails.
    pub(super) fn evict_below(&self, min_confidence: f32) -> Result<usize, AgentMemoryError> {
        let collection = self.store.select("procedural memory eviction")?;
        let is_below = |_, payload: Option<&Value>| {
            payload
                .and_then(procedure_confidence)
                .is_some_and(|confidence| confidence < min_confidence)
        };
        // One that cannot be read shows no confidence to evict it for.
        let low = RowSelection::among(collection.all_ids(), is_below, UnreadRow::IsAbsent);
        let evicted = collection_result(collection.delete_selected(&low))?;
        Ok(evicted.len())
    }

    /// Deletes a procedure by id.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or deletion fails.
    pub fn delete(&self, id: u64) -> Result<(), AgentMemoryError> {
        self.store.delete(id)
    }

    /// Serializes the procedures, each with its expiry, and their relations.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or JSON encoding fails, and
    /// `RestoreUnderWay` while the memory is being restored.
    pub fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        self.store.serialize()
    }

    /// Replaces the procedures and their relations with those
    /// [`Self::serialize`] wrote.
    ///
    /// Data that cannot be read, or an entry the collection refuses, changes
    /// nothing. A disk that fails while the entries are written may leave some
    /// of them beside the earlier ones: restoring again finishes.
    ///
    /// # Errors
    ///
    /// Returns an error when JSON decoding fails, collection access fails,
    /// or persistence operations fail, and `RestoreUnderWay` while another
    /// call restores the memory.
    pub fn deserialize(&self, data: &[u8]) -> Result<(), AgentMemoryError> {
        self.store.restore(data)
    }
}

/// The confidence of the procedure `payload` holds, `None` when it is that of
/// no procedure.
fn procedure_confidence(payload: &Value) -> Option<f32> {
    payload.get("name")?.as_str()?;
    payload.get("steps")?.as_array()?;
    Some(payload.get("confidence")?.as_f64()? as f32)
}

/// The procedure `payload` holds, found under `id` with this score; `None`
/// for a payload that is no procedure's.
fn procedure_match(id: u64, payload: Option<&Value>, score: f32) -> Option<ProcedureMatch> {
    let payload = payload?;
    let steps = payload.get("steps")?.as_array()?.iter();
    Some(ProcedureMatch {
        id,
        name: payload.get("name")?.as_str()?.to_string(),
        steps: steps.filter_map(|v| v.as_str().map(String::from)).collect(),
        confidence: procedure_confidence(payload)?,
        score,
    })
}
