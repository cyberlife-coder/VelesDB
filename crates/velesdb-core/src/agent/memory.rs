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

use super::memory_store::{rows_of, OnMissing, Section};
use super::snapshot::{read_expiries, SectionExpiries};
use crate::expiry::now_unix_secs;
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
    pub(super) eviction_config: EvictionConfig,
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
    /// called periodically to reclaim their storage. An entry whose expiry was
    /// reached is removed without asking the read gate: no read returns it.
    /// It also handles consolidation of old episodic memories to semantic memory
    /// based on the configured eviction policy.
    ///
    /// # Returns
    ///
    /// Statistics about the expiration operation.
    ///
    /// # Errors
    ///
    /// Returns an error when a removal or a consolidation fails, or when the
    /// read gate refuses the events to consolidate or the procedures to evict.
    /// What was removed or consolidated before it stays so; the next call goes
    /// on from there.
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

    /// Creates a snapshot of the current memory state. An event that a
    /// consolidation is making a fact of, in this view or another, is in it
    /// once, as the one or as the other; the consolidation waits for the three
    /// memories to be read.
    ///
    /// # Returns
    ///
    /// The version number of the created snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured or snapshot
    /// persistence fails, and `RestoreUnderWay` while this view or another one
    /// restores the memory.
    pub fn snapshot(&self) -> Result<u64, AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;
        Ok(manager.create_versioned_snapshot(&self.whole_state()?)?)
    }

    /// The entries of the three memories, each event in it once.
    fn whole_state(&self) -> Result<MemoryState, AgentMemoryError> {
        let facts = self.semantic.store.to_serialize()?;
        let events = self.episodic.store.to_serialize()?;
        let procedures = self.procedural.store.to_serialize()?;
        let _still = self.episodic.store.moves().still()?;
        Ok(MemoryState {
            semantic: rows_of(&facts)?,
            episodic: rows_of(&events)?,
            procedural: rows_of(&procedures)?,
            ttl: Vec::new(),
        })
    }

    /// Loads the most recent snapshot.
    ///
    /// # Returns
    ///
    /// The version number of the loaded snapshot.
    ///
    /// A snapshot that cannot be read, or holds an entry its collection
    /// refuses, changes nothing. A disk that fails while the entries are
    /// written may leave some of them beside the earlier ones: loading the
    /// snapshot again finishes. Of two restores at once, in two views, the
    /// second is refused. An entry another view removes meanwhile is removed,
    /// with its relations.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured, loading fails,
    /// or state restoration fails, and `RestoreUnderWay` while this view or
    /// another one restores the memory.
    pub fn load_latest_snapshot(&self) -> Result<u64, AgentMemoryError> {
        let manager = self.require_snapshot_manager()?;

        let (version, state) = manager.load_latest()?;
        self.restore_state(&state)?;
        Ok(version)
    }

    /// Loads a specific snapshot version.
    ///
    /// A snapshot that cannot be read, or holds an entry its collection
    /// refuses, changes nothing. A disk that fails while the entries are
    /// written may leave some of them beside the earlier ones: loading the
    /// snapshot again finishes. Of two restores at once, in two views, the
    /// second is refused. An entry another view removes meanwhile is removed,
    /// with its relations.
    ///
    /// # Errors
    ///
    /// Returns an error when snapshot manager is not configured, loading fails,
    /// or state restoration fails, and `RestoreUnderWay` while this view or
    /// another one restores the memory.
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
        // Each section is read and checked before anything is written: one
        // that cannot be restored leaves the three memories as they were.
        let [facts, events, procedures]: SectionExpiries = read_expiries(&state.ttl)?;
        let sections = [
            self.semantic.store.section(&state.semantic, &facts)?,
            self.episodic.store.section(&state.episodic, &events)?,
            self.procedural
                .store
                .section(&state.procedural, &procedures)?,
        ];
        let _restoring = self.episodic.store.moves().restoring()?;
        sections.into_iter().flatten().try_for_each(Section::write)
    }
}
