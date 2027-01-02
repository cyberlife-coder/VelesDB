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

use crate::collection::{RowSelection, UnreadRow};
use crate::{Database, Point};
use parking_lot::RwLock;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;

use super::error::AgentMemoryError;
use super::memory_helpers;
use super::reinforcement::{
    power_law_decay, FixedRate, ReinforcementContext, ReinforcementStrategy,
};
use super::ttl::{MemoryKind, MemoryTtl};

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
pub struct ProceduralMemory {
    collection_name: String,
    db: Arc<Database>,
    dimension: usize,
    ttl: Arc<MemoryTtl>,
    reinforcement_strategy: Arc<dyn ReinforcementStrategy>,
    stored_ids: RwLock<HashSet<u64>>,
    /// ACT-R decay exponent `d` for passive confidence decay at recall time.
    /// `None` disables decay (default — backward-compatible behaviour).
    activation_decay_exponent: Option<f32>,
}

impl ProceduralMemory {
    pub(super) const COLLECTION_NAME: &'static str = "_procedural_memory";

    /// Returns the name of the underlying `VelesDB` collection.
    #[must_use]
    pub fn collection_name(&self) -> &str {
        &self.collection_name
    }

    /// Returns the embedding dimension for this collection.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.dimension
    }

    /// Creates or opens procedural memory.
    ///
    /// # Errors
    ///
    /// Returns an error when collection creation/opening fails or dimensions mismatch.
    pub fn new_from_db(db: Arc<Database>, dimension: usize) -> Result<Self, AgentMemoryError> {
        Self::new(db, dimension, Arc::new(MemoryTtl::new()))
    }

    pub(crate) fn new(
        db: Arc<Database>,
        dimension: usize,
        ttl: Arc<MemoryTtl>,
    ) -> Result<Self, AgentMemoryError> {
        Self::open(db, dimension, ttl, memory_helpers::OnMissing::Create)
    }

    /// Opens the collection, creating or refusing it when absent as
    /// `on_missing` says.
    pub(super) fn open(
        db: Arc<Database>,
        dimension: usize,
        ttl: Arc<MemoryTtl>,
        on_missing: memory_helpers::OnMissing,
    ) -> Result<Self, AgentMemoryError> {
        let (collection_name, dimension, stored_ids) =
            memory_helpers::init_tracked_memory(&db, Self::COLLECTION_NAME, dimension, on_missing)?;
        memory_helpers::rebuild_ttl_from_payloads(
            &db,
            &collection_name,
            &ttl,
            MemoryKind::Procedural,
        )?;

        Ok(Self {
            collection_name,
            db,
            dimension,
            ttl,
            reinforcement_strategy: Arc::new(FixedRate::default()),
            stored_ids,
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

    /// Shared store path: persists the procedure, optionally with a durable
    /// `_veles_expires_at` payload field (epoch seconds) for TTL'd procedures.
    fn learn_internal(
        &self,
        procedure_id: u64,
        name: &str,
        steps: &[String],
        embedding: Option<&[f32]>,
        confidence: f32,
        expires_at: Option<u64>,
    ) -> Result<(), AgentMemoryError> {
        let vector = memory_helpers::resolve_embedding(self.dimension, embedding)?;
        let collection = memory_helpers::get_collection(&self.db, &self.collection_name)?;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);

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
        memory_helpers::attach_expiry(&mut payload, expires_at);
        let point = Point::new(procedure_id, vector, Some(payload));

        memory_helpers::upsert_points(&collection, vec![point])?;
        self.stored_ids.write().insert(procedure_id);
        Ok(())
    }

    /// Learns a procedure and assigns a TTL for auto-expiration.
    ///
    /// A `ttl_seconds` of `0` means "expire immediately": the procedure is
    /// eagerly removed (and any pre-existing point for `procedure_id` deleted),
    /// harmonising the behaviour with `SemanticMemory::store_with_ttl`. The
    /// embedding is still dimension-validated so callers get the same error
    /// contract as a real learn.
    ///
    /// The expiry is persisted as a reserved `_veles_expires_at` (epoch
    /// seconds) payload field, so the TTL survives a process restart: the
    /// in-memory map is rebuilt from payloads when the collection is reopened.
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
            if let Some(emb) = embedding {
                memory_helpers::validate_dimension(self.dimension, emb.len())?;
            }
            return self.delete(procedure_id);
        }
        let expires_at = MemoryTtl::now().saturating_add(ttl_seconds);
        self.learn_internal(
            procedure_id,
            name,
            steps,
            embedding,
            confidence,
            Some(expires_at),
        )?;
        self.ttl
            .set_expiry(MemoryKind::Procedural, procedure_id, expires_at);
        Ok(())
    }

    /// Durably sets (or refreshes) the TTL of an existing procedure.
    ///
    /// Unlike `AgentMemory::set_procedural_ttl` (in-memory map only, lost on
    /// restart), this persists the expiry to the reserved `_veles_expires_at`
    /// payload field, so it survives a restart. A `ttl_seconds` of 0 expires
    /// the procedure immediately.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when no procedure with `procedure_id` exists, or
    /// `CollectionError` when persistence fails.
    pub fn set_ttl_durable(
        &self,
        procedure_id: u64,
        ttl_seconds: u64,
    ) -> Result<(), AgentMemoryError> {
        memory_helpers::set_ttl_durable(
            &self.db,
            &self.collection_name,
            &self.ttl,
            MemoryKind::Procedural,
            procedure_id,
            ttl_seconds,
        )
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
        properties: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<u64, AgentMemoryError> {
        memory_helpers::relate_memory_points(
            &self.subsystem(),
            from_id,
            to_id,
            rel_type,
            properties,
        )
    }

    /// Returns the outgoing relations of a procedure.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn relations(
        &self,
        id: u64,
    ) -> Result<Vec<crate::collection::graph::GraphEdge>, AgentMemoryError> {
        memory_helpers::relations_of(
            &self.db,
            &self.collection_name,
            id,
            &self.ttl,
            MemoryKind::Procedural,
        )
    }

    /// Returns the incoming relations of a procedure (edges pointing at it).
    ///
    /// The mirror of [`Self::relations`]: edges whose *source* is TTL-expired
    /// are filtered out.
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn incoming_relations(
        &self,
        id: u64,
    ) -> Result<Vec<crate::collection::graph::GraphEdge>, AgentMemoryError> {
        memory_helpers::incoming_relations_of(
            &self.db,
            &self.collection_name,
            id,
            &self.ttl,
            MemoryKind::Procedural,
        )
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
    ) -> Result<super::BoundedRelations, AgentMemoryError> {
        memory_helpers::relations_of_bounded(
            &self.db,
            &self.collection_name,
            id,
            &self.ttl,
            MemoryKind::Procedural,
            cap,
        )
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
    ) -> Result<super::BoundedRelations, AgentMemoryError> {
        memory_helpers::incoming_relations_of_bounded(
            &self.db,
            &self.collection_name,
            id,
            &self.ttl,
            MemoryKind::Procedural,
            cap,
        )
    }

    /// Removes a relation edge created by [`Self::relate`].
    ///
    /// # Errors
    ///
    /// Returns `CollectionError` when the collection cannot be resolved.
    pub fn unrelate(&self, edge_id: u64) -> Result<bool, AgentMemoryError> {
        memory_helpers::unrelate_edge(&self.db, &self.collection_name, edge_id)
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
        let results = memory_helpers::search_filtered(
            &self.db,
            &self.collection_name,
            self.dimension,
            query_embedding,
            k,
            &self.ttl,
            MemoryKind::Procedural,
        )?;

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        Ok(results
            .into_iter()
            .filter_map(|r| {
                let mut pm = extract_procedure_match(&r.point, r.score)?;
                if let Some(exponent) = self.activation_decay_exponent {
                    let last_used = r
                        .point
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("last_used_at"))
                        .and_then(serde_json::Value::as_i64)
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
        self.subsystem().recompute(procedure_id, |stored| {
            Self::reinforced(stored, success, strategy)
        })
    }

    /// The payload of a procedure once reinforced: the `stored` one, with its
    /// confidence and its counts of use changed. Every other field, the
    /// durable TTL included, is as it was.
    fn reinforced(
        stored: Option<&serde_json::Value>,
        success: bool,
        strategy: &dyn ReinforcementStrategy,
    ) -> Result<serde_json::Value, AgentMemoryError> {
        let stored = stored
            .ok_or_else(|| AgentMemoryError::CollectionError("Missing payload".to_string()))?;
        let serde_json::Value::Object(fields) = stored else {
            return Err(AgentMemoryError::CollectionError(
                "the payload of the procedure is not an object: it has no confidence to change"
                    .to_string(),
            ));
        };
        let state = Self::extract_procedure_state(stored);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);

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
        Ok(serde_json::Value::Object(payload))
    }

    fn subsystem(&self) -> memory_helpers::MemorySubsystem<'_> {
        memory_helpers::MemorySubsystem {
            db: &self.db,
            collection_name: &self.collection_name,
            ttl: &self.ttl,
            kind: MemoryKind::Procedural,
        }
    }

    fn extract_procedure_state(payload: &serde_json::Value) -> ProcedureState {
        ProcedureState {
            confidence: payload
                .get("confidence")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.5) as f32,
            usage_count: payload
                .get("usage_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            created_at: payload
                .get("created_at")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
            last_used_at: payload
                .get("last_used_at")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
            success_count: payload
                .get("success_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            failure_count: payload
                .get("failure_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        }
    }

    /// Lists all tracked procedures.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access fails.
    pub fn list_all(&self) -> Result<Vec<ProcedureMatch>, AgentMemoryError> {
        memory_helpers::authorize_memory_read(
            &self.db,
            &self.collection_name,
            crate::observer::QueryOperationKind::Select,
            "procedural memory list_all",
        )?;
        let collection = memory_helpers::get_collection(&self.db, &self.collection_name)?;

        let all_ids: Vec<u64> = self.stored_ids.read().iter().copied().collect();
        let points = collection.get(&all_ids);

        Ok(points
            .into_iter()
            .flatten()
            .filter(|p| !self.ttl.is_expired(MemoryKind::Procedural, p.id))
            .filter_map(|p| extract_procedure_match(&p, 0.0))
            .collect())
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
        memory_helpers::authorize_memory_read(
            &self.db,
            &self.collection_name,
            crate::observer::QueryOperationKind::Select,
            "procedural memory eviction",
        )?;
        let collection = memory_helpers::get_collection(&self.db, &self.collection_name)?;
        let is_live = |id: &u64| !self.ttl.is_expired(MemoryKind::Procedural, *id);
        let ids = self
            .stored_ids
            .read()
            .iter()
            .copied()
            .filter(is_live)
            .collect();
        let is_below = |_, payload: Option<&serde_json::Value>| {
            payload
                .and_then(procedure_confidence)
                .is_some_and(|confidence| confidence < min_confidence)
        };
        // One that cannot be read shows no confidence to evict it for.
        let low = RowSelection::among(ids, is_below, UnreadRow::IsAbsent);
        let evicted = memory_helpers::collection_result(collection.delete_selected(&low))?;
        for id in &evicted {
            self.stored_ids.write().remove(id);
            self.ttl.remove(MemoryKind::Procedural, *id);
        }
        Ok(evicted.len())
    }

    /// Deletes a procedure by id.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or deletion fails.
    pub fn delete(&self, id: u64) -> Result<(), AgentMemoryError> {
        memory_helpers::delete_tracked_point(
            &self.db,
            &self.collection_name,
            id,
            &self.stored_ids,
            &self.ttl,
            MemoryKind::Procedural,
        )
    }

    /// Serializes all procedures into snapshot bytes.
    ///
    /// # Errors
    ///
    /// Returns an error when collection access or JSON encoding fails.
    pub fn serialize(&self) -> Result<Vec<u8>, AgentMemoryError> {
        memory_helpers::serialize_tracked_points(&self.db, &self.collection_name, &self.stored_ids)
    }

    /// Replaces procedural memory state from serialized snapshot bytes.
    ///
    /// # Errors
    ///
    /// Returns an error when JSON decoding fails, collection access fails,
    /// or persistence operations fail.
    pub fn deserialize(&self, data: &[u8]) -> Result<(), AgentMemoryError> {
        memory_helpers::deserialize_tracked_points(
            &self.db,
            &self.collection_name,
            data,
            &self.stored_ids,
        )
    }
}

/// The confidence of the procedure `payload` holds, `None` when it is that of
/// no procedure.
fn procedure_confidence(payload: &serde_json::Value) -> Option<f32> {
    payload.get("name")?.as_str()?;
    payload.get("steps")?.as_array()?;
    Some(payload.get("confidence")?.as_f64()? as f32)
}

/// Extracts a `ProcedureMatch` from a point's payload with the given similarity score.
fn extract_procedure_match(point: &Point, score: f32) -> Option<ProcedureMatch> {
    let payload = point.payload.as_ref()?;
    let confidence = procedure_confidence(payload)?;
    let name = payload.get("name")?.as_str()?.to_string();
    let steps: Vec<String> = payload
        .get("steps")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();

    Some(ProcedureMatch {
        id: point.id,
        name,
        steps,
        confidence,
        score,
    })
}
