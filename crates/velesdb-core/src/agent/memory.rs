//! `AgentMemory` - Unified memory interface for AI agents (EPIC-010)
//!
//! Provides three memory subsystems for AI agents:
//! - **`SemanticMemory`**: Long-term knowledge facts with vector similarity search
//! - **`EpisodicMemory`**: Event timeline with temporal and similarity queries
//! - **`ProceduralMemory`**: Learned patterns with confidence scoring
//!
//! # Enhanced Features
//!
//! - **TTL/Eviction**: Automatic expiration and memory consolidation
//! - **Snapshots**: Versioned state persistence and rollback
//! - **Time queries**: events read in the order of their time, by an index
//! - **Adaptive Reinforcement**: Extensible confidence update strategies

use super::memory_store::{collection_result, OnMissing};
use super::semantic_memory::{FreeIds, NewFact, StoredFact};
use super::snapshot::{read_expiries, SectionExpiries};
use crate::collection::{Collection, SeenRow};
use crate::expiry::{expiry_of, now_unix_secs};
use crate::{Database, Error};
use std::sync::Arc;

pub use super::episodic_memory::EpisodicMemory;
pub use super::error::AgentMemoryError;
pub use super::procedural_memory::{ProceduralMemory, ProcedureMatch};
pub use super::semantic_memory::SemanticMemory;
pub use super::snapshot::{MemoryState, SnapshotManager};
pub use super::ttl::{EvictionConfig, ExpireResult};

/// Default embedding dimension for memory collections.
pub const DEFAULT_DIMENSION: usize = 384;

/// Unified memory interface for AI agents.
///
/// Provides access to three memory subsystems:
/// - `semantic`: Long-term knowledge (vector storage; graph linkage planned)
/// - `episodic`: Event timeline with temporal context
/// - `procedural`: Learned patterns and action sequences
///
/// # Enhanced Features
///
/// - TTL management for automatic expiration
/// - Snapshot/restore for state persistence
/// - Events read in the order of their time, by an index
/// - Configurable eviction policies
///
/// It holds no state of its own beside its configuration: several of them on
/// one database, or statements over the three collections, see one memory.
pub struct AgentMemory {
    semantic: SemanticMemory,
    episodic: EpisodicMemory,
    procedural: ProceduralMemory,
    eviction_config: EvictionConfig,
    snapshot_manager: Option<SnapshotManager>,
}

impl AgentMemory {
    /// Creates a new `AgentMemory` instance from a `Database`.
    ///
    /// Initializes or connects to the three memory subsystem collections:
    /// - `_semantic_memory`: For knowledge facts
    /// - `_episodic_memory`: For event timeline
    /// - `_procedural_memory`: For learned patterns
    ///
    /// Uses the default embedding dimension (384).
    ///
    /// # Errors
    ///
    /// Returns an error when one of the underlying memory subsystems cannot be initialized.
    pub fn new(db: Arc<Database>) -> Result<Self, AgentMemoryError> {
        Self::with_dimension(db, DEFAULT_DIMENSION)
    }

    /// Creates a new `AgentMemory` with a custom embedding dimension.
    ///
    /// # Errors
    ///
    /// Returns an error when one of the underlying memory subsystems cannot be initialized.
    pub fn with_dimension(db: Arc<Database>, dimension: usize) -> Result<Self, AgentMemoryError> {
        Self::open(db, dimension, OnMissing::Create)
    }

    /// Opens the memory a database already holds, creating nothing — the
    /// constructor for a read, which must not write.
    ///
    /// Returns `Ok(None)` when none of the three memory collections exists
    /// (nothing was ever stored, so every read finds nothing), and the
    /// memory when all three do. [`Self::with_dimension`] creates whichever
    /// is missing; this never does.
    ///
    /// # Errors
    ///
    /// Returns [`AgentMemoryError::NotFound`] when only some of the three
    /// exist — the absent ones are refused, not created —,
    /// [`AgentMemoryError::DimensionMismatch`] when they hold another
    /// dimension than `dimension`, and [`AgentMemoryError::DatabaseError`]
    /// when another process has one open.
    pub fn open_existing(
        db: Arc<Database>,
        dimension: usize,
    ) -> Result<Option<Self>, AgentMemoryError> {
        let names = [
            SemanticMemory::COLLECTION_NAME,
            EpisodicMemory::COLLECTION_NAME,
            ProceduralMemory::COLLECTION_NAME,
        ];
        let absent = |name: &&str| {
            matches!(
                db.find_vector_collection(name),
                Err(Error::CollectionNotFound(_))
            )
        };
        if names.iter().all(absent) {
            return Ok(None);
        }
        Self::open(db, dimension, OnMissing::Refuse).map(Some)
    }

    /// Builds the three subsystems, creating or refusing an absent
    /// collection as `on_missing` says.
    fn open(
        db: Arc<Database>,
        dimension: usize,
        on_missing: OnMissing,
    ) -> Result<Self, AgentMemoryError> {
        Ok(Self {
            semantic: SemanticMemory::open(Arc::clone(&db), dimension, on_missing)?,
            episodic: EpisodicMemory::open(Arc::clone(&db), dimension, on_missing)?,
            procedural: ProceduralMemory::open(db, dimension, on_missing)?,
            eviction_config: EvictionConfig::default(),
            snapshot_manager: None,
        })
    }

    /// Configures eviction policies for automatic memory cleanup.
    #[must_use]
    pub fn with_eviction_config(mut self, config: EvictionConfig) -> Self {
        self.eviction_config = config;
        self
    }

    /// Enables snapshot management with a storage directory.
    ///
    /// # Arguments
    ///
    /// * `snapshot_dir` - Directory path for storing snapshots
    /// * `max_snapshots` - Maximum number of snapshots to retain
    #[must_use]
    pub fn with_snapshots(self, snapshot_dir: &str, max_snapshots: usize) -> Self {
        self.with_snapshots_in(snapshot_dir.as_ref(), max_snapshots)
    }

    /// [`Self::with_snapshots`] in a directory given as a path, whose name
    /// may not be UTF-8.
    #[must_use]
    pub fn with_snapshots_in(
        mut self,
        snapshot_dir: &std::path::Path,
        max_snapshots: usize,
    ) -> Self {
        self.snapshot_manager = Some(SnapshotManager::new(snapshot_dir, max_snapshots));
        self
    }

    /// Returns a reference to the semantic memory subsystem.
    #[must_use]
    pub fn semantic(&self) -> &SemanticMemory {
        &self.semantic
    }

    /// Returns a reference to the episodic memory subsystem.
    #[must_use]
    pub fn episodic(&self) -> &EpisodicMemory {
        &self.episodic
    }

    /// Returns a reference to the procedural memory subsystem.
    #[must_use]
    pub fn procedural(&self) -> &ProceduralMemory {
        &self.procedural
    }

    /// Sets when a semantic fact expires: `ttl_seconds` from now, whatever
    /// it was. 0 expires it at once. The expiry is stored in its row, and
    /// kept across a restart.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when there is no live one with this `id`, or
    /// `CollectionError` when the write fails.
    pub fn set_semantic_ttl(&self, id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.semantic.set_ttl(id, ttl_seconds)
    }

    /// Sets when an episodic event expires: `ttl_seconds` from now, whatever
    /// it was. 0 expires it at once. The expiry is stored in its row, and
    /// kept across a restart.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when there is no live one with this `id`, or
    /// `CollectionError` when the write fails.
    pub fn set_episodic_ttl(&self, id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.episodic.set_ttl(id, ttl_seconds)
    }

    /// Sets when a procedure expires: `ttl_seconds` from now, whatever
    /// it was. 0 expires it at once. The expiry is stored in its row, and
    /// kept across a restart.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` when there is no live one with this `id`, or
    /// `CollectionError` when the write fails.
    pub fn set_procedural_ttl(&self, id: u64, ttl_seconds: u64) -> Result<(), AgentMemoryError> {
        self.procedural.set_ttl(id, ttl_seconds)
    }

    /// Removes the entries that have exceeded their TTL.
    ///
    /// No read returns an expired entry, swept or not. This method should be
    /// called periodically to reclaim their storage.
    /// It also handles consolidation of old episodic memories to semantic memory
    /// based on the configured eviction policy.
    ///
    /// # Returns
    ///
    /// Statistics about the expiration operation.
    ///
    /// # Errors
    ///
    /// Returns an error when a removal or a consolidation fails.
    pub fn auto_expire(&self) -> Result<ExpireResult, AgentMemoryError> {
        let mut result = ExpireResult {
            semantic_expired: self.semantic.store.sweep()?,
            episodic_expired: self.episodic.store.sweep()?,
            procedural_expired: self.procedural.store.sweep()?,
            ..ExpireResult::default()
        };

        let threshold = self.eviction_config.consolidation_age_threshold;
        if threshold > 0 {
            let seconds = |count: u64| i64::try_from(count).unwrap_or(i64::MAX);
            let cutoff = seconds(now_unix_secs()).saturating_sub(seconds(threshold));
            let outcome = self.consolidate_old_episodes(cutoff)?;
            result.episodic_consolidated = outcome.consolidated;
            result.consolidation_truncated = outcome.truncated;
        }

        result.procedural_evicted =
            self.evict_low_confidence_procedures(self.eviction_config.min_confidence_threshold)?;

        Ok(result)
    }

    /// Evicts procedures with confidence below the threshold.
    ///
    /// # Arguments
    ///
    /// * `min_confidence` - Minimum confidence threshold (0.0 - 1.0)
    ///
    /// # Returns
    ///
    /// Number of procedures evicted.
    ///
    /// # Errors
    ///
    /// Returns an error when listing or deleting procedures fails.
    pub fn evict_low_confidence_procedures(
        &self,
        min_confidence: f32,
    ) -> Result<usize, AgentMemoryError> {
        self.procedural.evict_below(min_confidence)
    }

    /// Returns the snapshot manager, or an error if not configured.
    ///
    /// RF-DEDUP: Eliminates the repeated `ok_or_else(|| SnapshotError(...))` pattern
    /// across `snapshot`, `load_latest_snapshot`, `load_snapshot_version`, and
    /// `list_snapshot_versions`.
    fn require_snapshot_manager(&self) -> Result<&SnapshotManager, AgentMemoryError> {
        self.snapshot_manager.as_ref().ok_or_else(|| {
            AgentMemoryError::SnapshotError("Snapshot manager not configured".to_string())
        })
    }

    /// Creates a snapshot of the current memory state.
    ///
    /// # Returns
    ///
    /// The version number of the created snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured or snapshot persistence fails.
    pub fn snapshot(&self) -> Result<u64, AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;

        let state = MemoryState {
            semantic: self.semantic.serialize()?,
            episodic: self.episodic.serialize()?,
            procedural: self.procedural.serialize()?,
            ttl: Vec::new(),
        };

        Ok(manager.create_versioned_snapshot(&state)?)
    }

    /// Loads the most recent snapshot.
    ///
    /// # Returns
    ///
    /// The version number of the loaded snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured, loading fails,
    /// or state restoration fails.
    pub fn load_latest_snapshot(&self) -> Result<u64, AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;

        let (version, state) = manager.load_latest()?;
        self.restore_state(&state)?;
        Ok(version)
    }

    /// Loads a specific snapshot version.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured, loading fails,
    /// or state restoration fails.
    pub fn load_snapshot_version(&self, version: u64) -> Result<(), AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;

        let state = manager.load_version(version)?;
        self.restore_state(&state)?;
        Ok(())
    }

    /// Lists all available snapshot versions.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured or listing fails.
    pub fn list_snapshot_versions(&self) -> Result<Vec<u64>, AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;
        Ok(manager.list_versions()?)
    }

    /// Executes a `VelesQL` query against the semantic memory collection.
    ///
    /// Delegates to `Collection::execute_query_str` on the `_semantic_memory`
    /// collection. Use standard `VelesQL` syntax including `WHERE vector NEAR $v`,
    /// payload filters, `ORDER BY`, and `WITH` options. TTL-expired entries are
    /// filtered from the results, matching the native query APIs.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection is missing or the query fails.
    pub fn query_semantic(
        &self,
        sql: &str,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
        self.semantic.store.velesql(sql, params)
    }

    /// Executes a `VelesQL` query against the episodic memory collection.
    ///
    /// Delegates to `Collection::execute_query_str` on the `_episodic_memory`
    /// collection. Supports payload field filters like `WHERE timestamp > N`,
    /// `ORDER BY timestamp DESC`, and similarity search via `NEAR`. TTL-expired
    /// entries are filtered from the results, matching the native query APIs.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection is missing or the query fails.
    pub fn query_episodic(
        &self,
        sql: &str,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
        self.episodic.store.velesql(sql, params)
    }

    /// Executes a `VelesQL` query against the procedural memory collection.
    ///
    /// Delegates to `Collection::execute_query_str` on the `_procedural_memory`
    /// collection. Supports payload field filters like `WHERE confidence > 0.7`,
    /// `ORDER BY confidence DESC`, and scan queries. TTL-expired entries are
    /// filtered from the results, matching the native query APIs.
    ///
    /// # Errors
    ///
    /// Returns an error if the collection is missing or the query fails.
    pub fn query_procedural(
        &self,
        sql: &str,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<crate::SearchResult>, AgentMemoryError> {
        self.procedural.store.velesql(sql, params)
    }

    fn restore_state(&self, state: &MemoryState) -> Result<(), AgentMemoryError> {
        // Read before anything is written: a section that is no such one
        // leaves the memory as it was.
        let [facts, events, procedures]: SectionExpiries = read_expiries(&state.ttl)?;
        self.semantic.store.restore(&state.semantic, &facts)?;
        self.episodic.store.restore(&state.episodic, &events)?;
        self.procedural
            .store
            .restore(&state.procedural, &procedures)
    }

    /// Migrates episodic events older than `cutoff_timestamp` into semantic
    /// memory, capped at `eviction_config.max_entries_per_cycle` per call.
    ///
    /// The episodic id is *not* reused verbatim as the semantic id: the fact
    /// goes to a free id when that one is taken, so consolidation never
    /// clobbers an existing fact even when the two subsystems share a numeric
    /// id.
    fn consolidate_old_episodes(
        &self,
        cutoff_timestamp: i64,
    ) -> Result<ConsolidationOutcome, AgentMemoryError> {
        let cap = self.eviction_config.max_entries_per_cycle;
        // Fetch one past the cap so we can tell whether more old events remain
        // than this cycle will process (the "truncated" signal).
        let old_events = self
            .episodic
            .older_than_unchecked(cutoff_timestamp, cap.saturating_add(1))?;
        let truncated = old_events.len() > cap;
        let (mut consolidated, mut free) = (0, FreeIds::default());
        for (id, _, _) in old_events.into_iter().take(cap) {
            consolidated += usize::from(self.consolidate(id, &mut free)?);
        }
        Ok(ConsolidationOutcome {
            consolidated,
            truncated,
        })
    }

    /// Makes a fact of event `id`, with the event's expiry if it has one, and
    /// says whether it did. An event another write changed or removed
    /// meanwhile is left to the next cycle, and its fact taken back.
    fn consolidate(&self, id: u64, free: &mut FreeIds) -> Result<bool, AgentMemoryError> {
        let events = self.episodic.store.collection()?;
        let Some((seen, fact)) = self.fact_of(&events, id, free)? else {
            return Ok(false);
        };
        if collection_result(events.delete_seen(seen))? {
            return Ok(true);
        }
        self.semantic.take_back(&fact)?;
        Ok(false)
    }

    /// Stores the fact that event `id` becomes, and returns it with the row it
    /// is made of. That row is read before the description and the embedding:
    /// when it is still the same at the end, so were they.
    fn fact_of(
        &self,
        events: &Collection,
        id: u64,
        free: &mut FreeIds,
    ) -> Result<Option<(SeenRow, StoredFact)>, AgentMemoryError> {
        let Some(seen) = collection_result(events.see_row(id))? else {
            return Ok(None);
        };
        let Some((description, _, embedding)) = self.episodic.get_with_embedding(id)? else {
            return Ok(None);
        };
        let fact = NewFact {
            content: &description,
            embedding: &embedding,
            expires_at: expiry_of(seen.payload()),
        };
        let stored = self.semantic.store_free(id, &fact, free)?;
        Ok(Some((seen, stored)))
    }
}

/// Outcome of one consolidation pass.
struct ConsolidationOutcome {
    /// Number of episodes migrated to semantic memory this cycle.
    consolidated: usize,
    /// `true` when more old episodes remained than the per-cycle cap allowed.
    truncated: bool,
}
