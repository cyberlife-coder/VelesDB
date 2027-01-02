//! Database facade and orchestration layer for collection lifecycle and query routing.
//!
//! This module is split into focused submodules:
//!
//! - [`collection_ops`] — Collection CRUD dispatcher (create, delete, list, get)
//! - [`vector_ops`] — Vector collection create/get
//! - [`graph_ops`] — Graph collection create/get
//! - [`metadata_ops`] — Metadata-only collection create/get
//! - [`query_engine`] — `VelesQL` query execution, plan caching, DML dispatch
//! - [`query_join`] — JOIN execution strategies (lookup, filtered, condition pushdown)
//! - [`dml_executor`] — DML mutations (INSERT EDGE, DELETE, DELETE EDGE, SELECT EDGES, INSERT NODE)
//! - [`persistence`] — Loading collections from disk at startup
//! - [`gated_writes`] — Writes that are no statement, asked of the observer first
//! - [`training`] — `TRAIN QUANTIZER` statement execution
//! - [`stats`] — Collection statistics (analyze, cache)
//! - [`database_helpers`] — DML value conversion and JOIN column store helpers

use crate::collection::{GraphCollection, MetadataCollection, VectorCollection};
use crate::observer::DatabaseObserver;
use crate::simd_dispatch;
use crate::storage::dir_lock;
use crate::{Error, Result};

/// Shared out-cell for the executed filter strategy, threaded from the
/// EXPLAIN ANALYZE counted path down to the base collection's query pipeline.
pub(crate) type StrategyProbeSlot = std::sync::Arc<crate::guardrails::ExecutedStrategyCell>;

mod admin_executor;
mod collection_ops;
mod ddl_executor;
mod dir_moves;
mod dml_executor;
mod gated_search;
mod gated_writes;
mod graph_ops;
mod handle_read;
mod introspection_executor;
mod join_pushdown;
mod lookup;
mod match_query;
mod metadata_ops;
mod name_locks;
mod open_dirs;
mod operation_kind;
mod persistence;
mod plan_cache;
mod plan_key;
mod query_engine;
mod query_engine_agg;
mod query_engine_dml;
mod query_engine_join;
mod query_join;
mod read_authorization;
mod registration;
mod stats;
mod subquery_resolver;
mod training;
mod vector_ops;
mod vector_options;

#[cfg(feature = "persistence")]
mod database_helpers;

#[cfg(all(test, feature = "persistence"))]
mod circuit_breaker_contract_tests;
#[cfg(all(test, feature = "persistence"))]
mod collection_ops_tests;
#[cfg(all(test, feature = "persistence"))]
mod database_helpers_tests;
#[cfg(all(test, feature = "persistence"))]
mod database_tests;
#[cfg(all(test, feature = "persistence"))]
mod ddl_executor_tests;
#[cfg(all(test, feature = "persistence"))]
mod failed_open_tests;
#[cfg(all(test, feature = "persistence"))]
mod foreign_code_tests;
#[cfg(all(test, feature = "persistence"))]
mod gated_search_tests;
#[cfg(all(test, feature = "persistence"))]
mod graph_ops_tests;
#[cfg(all(test, feature = "persistence"))]
mod guardrails_wiring_tests;
#[cfg(all(test, feature = "persistence"))]
mod hnsw_config_wiring_tests;
#[cfg(all(test, feature = "persistence"))]
mod in_use_tests;
#[cfg(all(test, feature = "persistence"))]
mod kept_life_tests;
#[cfg(all(test, feature = "persistence"))]
mod lock_file_tests;
#[cfg(all(test, feature = "persistence"))]
mod metrics_wiring_tests;
#[cfg(all(test, feature = "persistence"))]
mod name_lock_tests;
#[cfg(all(test, feature = "persistence"))]
mod one_directory_tests;
#[cfg(all(test, feature = "persistence"))]
mod plan_cache_tests;
#[cfg(all(test, feature = "persistence"))]
mod query_compound_aggregate_tests;
#[cfg(all(test, feature = "persistence"))]
mod query_engine_tests;
#[cfg(all(test, feature = "persistence"))]
mod query_join_tests;
#[cfg(all(test, feature = "persistence"))]
mod query_qualifier_tests;
#[cfg(all(test, feature = "persistence"))]
mod query_row_tests;
#[cfg(all(test, feature = "persistence"))]
mod recreated_collection_tests;
#[cfg(all(test, feature = "persistence"))]
mod refused_delete_tests;
#[cfg(all(test, feature = "persistence"))]
mod row_change_tests;
#[cfg(all(test, feature = "persistence"))]
mod stats_tests;
#[cfg(all(test, feature = "persistence"))]
mod stream_release_tests;
#[cfg(all(test, feature = "persistence"))]
mod tombstone_tests;
#[cfg(all(test, feature = "persistence"))]
mod training_tests;
#[cfg(all(test, feature = "persistence"))]
mod unread_answer_tests;
#[cfg(all(test, feature = "persistence"))]
mod unread_row_scope_tests;
#[cfg(all(test, feature = "persistence"))]
mod unread_row_tests;
#[cfg(all(test, feature = "persistence"))]
mod whole_create_tests;
#[cfg(all(test, feature = "persistence"))]
mod whole_delete_tests;

pub use gated_search::{GatedRead, ReadGrant};
pub use gated_writes::DeleteGrant;
pub use handle_read::HandleRead;
pub use lookup::CollectionNames;
pub use match_query::MatchScoring;
pub use vector_options::VectorSettings;

/// Database instance managing collections and storage.
///
/// # Lifecycle
///
/// `Database::open()` automatically loads all previously created collections from disk.
/// There is no need to call `load_collections()` separately.
///
/// # Extension
///
/// Use [`Database::open_with_observer`] to inject a [`DatabaseObserver`]
/// implementation — an out-of-tree policy layer, say — without modifying this
/// crate.
#[cfg(feature = "persistence")]
pub struct Database {
    /// Path to the data directory
    data_dir: std::path::PathBuf,
    /// Root configuration applied to every subsystem.
    ///
    /// Stored as an `Arc` so `Database::config()` can hand out cheap,
    /// cloneable references without forcing the whole struct onto the
    /// heap or locking. The value is populated at construction time
    /// (`open`, `open_with_observer`, or `open_with_config`) and is
    /// immutable for the life of the `Database` — Wave 3 never needs
    /// to mutate the root config at runtime, and making it immutable
    /// rules out a large class of surprising behaviours.
    config: std::sync::Arc<crate::config::VelesConfig>,
    /// Typed registry: vector collections.
    vector_colls: parking_lot::RwLock<std::collections::HashMap<String, VectorCollection>>,
    /// Typed registry: graph collections.
    graph_colls: parking_lot::RwLock<std::collections::HashMap<String, GraphCollection>>,
    /// Typed registry: metadata-only collections.
    metadata_colls: parking_lot::RwLock<std::collections::HashMap<String, MetadataCollection>>,
    /// Cached collection statistics for CBO planning.
    collection_stats: parking_lot::RwLock<
        std::collections::HashMap<String, crate::collection::stats::CollectionStats>,
    >,
    /// Optional lifecycle observer (an out-of-tree policy layer implementing
    /// [`DatabaseObserver`]: RBAC, audit, multi-tenant).
    observer: Option<std::sync::Arc<dyn DatabaseObserver>>,
    /// Monotonic DDL schema version counter (CACHE-01).
    ///
    /// Incremented on every create/drop collection operation.
    /// Used by `CompiledPlanCache` to invalidate cached query plans.
    schema_version: std::sync::atomic::AtomicU64,
    /// Compiled query plan cache (CACHE-02).
    ///
    /// Stores recently compiled `QueryPlan` instances keyed by `PlanKey`.
    /// Default sizing: L1 = 1K hot entries, L2 = 10K LRU entries.
    compiled_plan_cache: crate::cache::CompiledPlanCache,
    /// JOIN-side points cache keyed by collection name (CACHE-03).
    ///
    /// An entry is valid only while its `(schema_version, write_generation)`
    /// stamp matches the live counters, so any mutation — or a drop/recreate
    /// under the same name — forces a rebuild. Entries are also purged
    /// eagerly on `delete_collection`. An entry holding expiring points is
    /// valid until the first of them expires, which no counter tells.
    join_store_cache:
        parking_lot::RwLock<std::collections::HashMap<String, query_join::JoinStoreEntry>>,
    /// The live query guard-rails (EPIC-048): the single source every
    /// collection's `GuardRails` is set from.
    ///
    /// [`Database::update_guardrails`] replaces it and pushes it to every
    /// registered collection; every registration path pushes it to the
    /// collection it admits (`Database::admit_collection`). **Not persisted**
    /// — a reopened database starts from `QueryLimits::default()` with its
    /// `timeout_ms` seeded from `[search].query_timeout_ms` (#2087).
    ///
    /// Lock order: taken *before* the three registries, on both sides. The
    /// update holds it for write while it reads them; a registration holds it
    /// for read across its registry insert, so an update racing a
    /// registration either ran first (the registration pushes its value) or
    /// waits until the collection is in a registry (the update reaches it).
    guardrail_limits: parking_lot::RwLock<crate::guardrails::QueryLimits>,
    /// One lock per collection name, held by whatever decides what the
    /// name is: a create, a delete, the open of a collection found on disk
    /// by a getter or by the load ([`Database::load_collections`]).
    ///
    /// Taken before every other lock of the database. Under it, a create
    /// takes `creating` and under that the registries, to count;
    /// `open_dirs`, alone; then `guardrail_limits`, under it `creating`,
    /// and under that its registry. An open takes `open_dirs`, alone, then
    /// `guardrail_limits` and under it its registry. A delete takes
    /// `open_dirs`, each registry, `collection_stats` and
    /// `join_store_cache`, one at a time.
    names: name_locks::NameLocks,
    /// The creates that found their name free and have not registered
    /// their collection yet. Counted with the registries against
    /// `limits.max_collections`, under this lock, so creates that run
    /// together cannot all see the last free place.
    creating: parking_lot::Mutex<usize>,
    /// The collection directories that are open, each under the name that
    /// claimed it, and the ones whose open failed (`open_dirs`).
    open_dirs: open_dirs::OpenDirs,
    /// What the events of the agent memory move under, for every view of it.
    pub(crate) event_moves: crate::agent::moves::EventMoves,
    /// Stands for this database beside the collections it has open: no other
    /// database of the process takes one over while this is there.
    open: std::sync::Arc<()>,
    /// Exclusive file lock preventing multi-process corruption, held for its
    /// drop alone.
    ///
    /// The last field, so the last dropped: the drop of the registries writes
    /// what the streams still hold, and a database opened by then would write
    /// the same files.
    _lock_file: std::fs::File,
}

#[cfg(feature = "persistence")]
impl Database {
    /// Opens or creates a database, **automatically loading all existing collections**.
    ///
    /// This replaces the previous `open()` + `load_collections()` two-step pattern.
    /// The new `open()` is a strict auto-load: all `config.json` directories under
    /// `path` are loaded on startup.
    ///
    /// Uses the default [`VelesConfig`](crate::config::VelesConfig) — every
    /// subsystem behaves identically to the pre-Wave-3 version of this
    /// function, so existing callers keep their exact behaviour. Users
    /// that need to customise subsystem limits or WAL batching should
    /// call [`Database::open_with_config`] instead.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or accessed.
    pub fn open<P: AsRef<std::path::Path>>(path: P) -> Result<Self> {
        Self::open_impl(path, None, None)
    }

    /// Opens a database with an explicit [`VelesConfig`](crate::config::VelesConfig).
    ///
    /// Every subsystem that honours a config field (HNSW defaults, WAL
    /// batching, runtime limits, search quality) reads from the passed
    /// instance. A clone is stored inside the `Database` and retained
    /// for the lifetime of the handle so sub-systems can consult it
    /// without re-parsing a TOML file.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created, the lock
    /// cannot be acquired, or any already-present collection exceeds
    /// the limits declared in `config.limits` (see
    /// [`Database::open`] for the default-limit behaviour).
    pub fn open_with_config<P: AsRef<std::path::Path>>(
        path: P,
        config: crate::config::VelesConfig,
    ) -> Result<Self> {
        Self::open_impl(path, None, Some(config))
    }

    /// Opens a database with a [`DatabaseObserver`], the port an out-of-tree
    /// policy layer implements.
    ///
    /// The observer receives lifecycle hooks for every collection operation,
    /// enabling RBAC, audit logging, multi-tenant routing, etc.
    ///
    /// Equivalent to [`Database::open`] plus the observer injection —
    /// applies the default [`VelesConfig`](crate::config::VelesConfig).
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be created or accessed.
    pub fn open_with_observer<P: AsRef<std::path::Path>>(
        path: P,
        observer: std::sync::Arc<dyn DatabaseObserver>,
    ) -> Result<Self> {
        Self::open_impl(path, Some(observer), None)
    }

    /// Opens a database with both an explicit [`crate::VelesConfig`] and a
    /// [`crate::DatabaseObserver`]. Used by the premium shell that layers
    /// RBAC/audit on top of a tenant-specific config file.
    ///
    /// # Errors
    ///
    /// Same as [`Database::open_with_config`].
    pub fn open_with_observer_and_config<P: AsRef<std::path::Path>>(
        path: P,
        observer: std::sync::Arc<dyn DatabaseObserver>,
        config: crate::config::VelesConfig,
    ) -> Result<Self> {
        Self::open_impl(path, Some(observer), Some(config))
    }

    fn open_impl<P: AsRef<std::path::Path>>(
        path: P,
        observer: Option<std::sync::Arc<dyn DatabaseObserver>>,
        config: Option<crate::config::VelesConfig>,
    ) -> Result<Self> {
        // Validate at the consumption boundary: a `VelesConfig` built
        // programmatically (not through a loader) never passes through
        // `validate()`, so an out-of-range field would otherwise reach the
        // engine unchecked. Loaders already validate, but re-validating here
        // is cheap and closes the bypass for direct API callers.
        let config = config.unwrap_or_default();
        config
            .validate()
            .map_err(|e| Error::Config(e.to_string()))?;

        // Resolved once: a link on the way that comes to lead elsewhere, or a
        // process that changes directory, moves no file of this database.
        let data_dir = crate::index::dir_life::made(&path)?;

        // Acquire exclusive file lock to prevent multi-process corruption
        let lock_path = data_dir.join("velesdb.lock");
        let lock_file = dir_lock::acquire(&lock_path, dir_lock::STARTING)?
            .ok_or_else(|| Error::DatabaseLocked(path.as_ref().display().to_string()))?;

        // Before a link led its path here, a handle kept was elsewhere.
        crate::index::wal_appender::forget_led_elsewhere();

        // What a delete moved aside and a crash, or a failed removal, left
        // in the data directory goes before any collection is loaded.
        dir_moves::sweep(&data_dir);

        // Log SIMD features detected at startup
        let features = simd_dispatch::simd_features_info();
        tracing::info!(
            avx512 = features.avx512f,
            avx2 = features.avx2,
            "SIMD features detected - direct dispatch enabled"
        );

        let db = Self::with_no_collection(data_dir, lock_file, config, observer);

        // Auto-load all existing collections from disk (replaces manual load_collections()).
        db.load_collections()?;

        Ok(db)
    }

    /// A database over `data_dir`, locked by `lock_file`, that holds no
    /// collection yet.
    fn with_no_collection(
        data_dir: std::path::PathBuf,
        lock_file: std::fs::File,
        config: crate::config::VelesConfig,
        observer: Option<std::sync::Arc<dyn DatabaseObserver>>,
    ) -> Self {
        // The global guard-rails seed their timeout from `[search]` — the
        // entry was parsed, validated and never read until now (#2087).
        // `update_guardrails` still overrides it at runtime. Read before
        // `config` moves into its `Arc`.
        let seeded_timeout_ms = config.search.query_timeout_ms;
        Self {
            data_dir,
            _lock_file: lock_file,
            config: std::sync::Arc::new(config),
            vector_colls: parking_lot::RwLock::new(std::collections::HashMap::new()),
            graph_colls: parking_lot::RwLock::new(std::collections::HashMap::new()),
            metadata_colls: parking_lot::RwLock::new(std::collections::HashMap::new()),
            collection_stats: parking_lot::RwLock::new(std::collections::HashMap::new()),
            observer,
            schema_version: std::sync::atomic::AtomicU64::new(0),
            compiled_plan_cache: crate::cache::CompiledPlanCache::new(1_000, 10_000),
            join_store_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            guardrail_limits: parking_lot::RwLock::new(crate::guardrails::QueryLimits {
                timeout_ms: seeded_timeout_ms,
                ..crate::guardrails::QueryLimits::default()
            }),
            names: name_locks::NameLocks::default(),
            creating: parking_lot::Mutex::new(0),
            open_dirs: open_dirs::OpenDirs::default(),
            event_moves: crate::agent::moves::EventMoves::default(),
            open: std::sync::Arc::default(),
        }
    }

    /// Returns a reference to the root [`VelesConfig`](crate::config::VelesConfig)
    /// that was supplied at construction (or the default if the database
    /// was opened via [`Database::open`]).
    ///
    /// Sub-systems (`vector_ops`, `query_engine`, `stats`, …) consult this
    /// through `database.config()` when they need to honour a user-supplied
    /// limit or toggle — the shared `Arc` makes the call free of locks
    /// and cheap to propagate to background threads.
    #[must_use]
    pub fn config(&self) -> &crate::config::VelesConfig {
        &self.config
    }

    /// Returns a cheap, cloneable handle to the root config.
    ///
    /// Use this when you need to move the config into a thread or
    /// long-lived closure that outlives the current `&self` borrow.
    #[must_use]
    pub fn config_arc(&self) -> std::sync::Arc<crate::config::VelesConfig> {
        std::sync::Arc::clone(&self.config)
    }

    /// Returns the path of the data directory, as it was when the database
    /// was opened: the canonical one, or, where the system resolves none, an
    /// absolute one.
    #[must_use]
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// Returns the on-disk directory for a validated collection `name`
    /// ([`dir_in`](Self::dir_in) the data directory).
    pub(super) fn collection_dir(&self, name: &str) -> Result<std::path::PathBuf> {
        Self::dir_in(&self.data_dir, name)
    }

    /// The directory of the collection `name` in `parent`: the data
    /// directory, or a create's staging directory.
    ///
    /// Every join of a collection's name in this module is made here, so
    /// [`crate::validation::validate_collection_name`] sits at the join
    /// itself — no path reaches the filesystem on a caller's word that
    /// validation already ran upstream. The post-join parent comparison
    /// is the containment barrier the validation alone does not
    /// spell out.
    pub(super) fn dir_in(parent: &std::path::Path, name: &str) -> Result<std::path::PathBuf> {
        crate::validation::validate_collection_name(name)?;
        let candidate = parent.join(name);
        if candidate.parent() != Some(parent) {
            return Err(crate::error::Error::InvalidCollectionName {
                name: name.to_string(),
                reason: "resolves outside the database directory".to_string(),
            });
        }
        Ok(candidate)
    }

    /// Returns the current DDL schema version counter.
    #[must_use]
    pub fn schema_version(&self) -> u64 {
        self.schema_version
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Returns a reference to the compiled query plan cache.
    #[must_use]
    pub fn plan_cache(&self) -> &crate::cache::CompiledPlanCache {
        &self.compiled_plan_cache
    }

    // =========================================================================
    // Deprecated observer notification shims
    // =========================================================================

    /// Invokes the observer's `on_upsert` directly.
    ///
    /// Core already reports every write to a collection this database
    /// registered — `VelesQL` DML and the programmatic collection API alike —
    /// from the collection's storage entry points (see
    /// `Database::admit_collection`). Calling this after such a write reports
    /// it a second time.
    ///
    /// No-op when no observer is registered.
    #[deprecated(
        since = "3.9.0",
        note = "Telemetry is now invoked inside the core use-case layer. \
                This shim is retained for backward compatibility and will be \
                removed in a future major version. Callers should stop invoking \
                it to avoid double-counting once they upgrade."
    )]
    pub fn notify_upsert(&self, collection: &str, point_count: usize) {
        if let Some(ref obs) = self.observer {
            obs.on_upsert(collection, point_count);
        }
    }

    /// Invokes the observer's `on_query` directly.
    ///
    /// Core already reports every completed read it runs or gates —
    /// `execute_query`, `execute_aggregate`, `gated_search` and
    /// `run_gated_read` — once per statement or search. Calling this after
    /// one reports it a second time.
    ///
    /// No-op when no observer is registered.
    #[deprecated(
        since = "3.9.0",
        note = "See notify_upsert deprecation note. Telemetry is now invoked \
                inside the core use-case layer; callers should stop invoking \
                this shim to avoid double-counting once they upgrade."
    )]
    pub fn notify_query(&self, collection: &str, duration_us: u64) {
        if let Some(ref obs) = self.observer {
            obs.on_query(collection, duration_us);
        }
    }
}

// Declared last: `scripts/check-durability-barrier.py` reads a file up to
// its first test-only module, and this one creates the lock file above.
#[cfg(test)]
mod open_hooks;
