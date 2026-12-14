//! Collection internal types (struct fields, streaming methods).
//!
//! Configuration types (`CollectionConfig`, `CURRENT_SCHEMA_VERSION`) live in
//! the sibling `collection_config` module.

use crate::collection::graph::property_index::CompositeRangeIndex;
use crate::collection::graph::{
    ConcurrentEdgeStore, GraphSchema, LabelIndex, PropertyIndex, RangeIndex,
};
use crate::collection::order_by_advisor::OrderByIndexAdvisor;
use crate::collection::stats::CollectionStats;
use crate::collection::streaming::AsyncIndexBuilder;
#[cfg(feature = "persistence")]
use crate::collection::streaming::{DeferredIndexer, StreamIngester};
use crate::distance::DistanceMetric;
use crate::guardrails::GuardRails;
use crate::index::sparse::SparseInvertedIndex;
use crate::index::wal_appender::WalAppender;
use crate::index::{Bm25Index, HnswIndex, SecondaryIndex};
use crate::lock_audit::{Mutex, RwLock};
#[cfg(feature = "persistence")]
use crate::quantization::{PQVector, ProductQuantizer, StorageMode};
use crate::storage::{LogPayloadStorage, MmapStorage, VectorStorage};
use crate::velesql::{QueryCache, QueryPlanner};
use arc_swap::ArcSwapOption;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) use super::collection_config::{CollectionConfig, CURRENT_SCHEMA_VERSION};

type PqTrainingSample = (u64, Vec<f32>);

/// Type of collection: Vector-based or Metadata-only.
///
/// # Examples
///
/// ```rust,ignore
/// use velesdb_core::{CollectionType, DistanceMetric, StorageMode};
///
/// // Vector collection (standard)
/// let vector_type = CollectionType::Vector {
///     dimension: 768,
///     metric: DistanceMetric::Cosine,
///     storage_mode: StorageMode::Full,
/// };
///
/// // Metadata-only collection (no vectors)
/// let metadata_type = CollectionType::MetadataOnly;
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub enum CollectionType {
    /// Standard vector collection with HNSW index.
    Vector {
        /// Vector dimension (e.g., 768 for BERT embeddings).
        dimension: usize,
        /// Distance metric for similarity calculations.
        metric: DistanceMetric,
        /// Storage mode for vector quantization.
        storage_mode: StorageMode,
    },
    /// Metadata-only collection (no vectors, no HNSW index).
    ///
    /// Ideal for reference tables, catalogs, and metadata storage.
    /// Supports CRUD operations and `VelesQL` queries on payload.
    /// Does NOT support vector search operations.
    MetadataOnly,

    /// Graph collection for knowledge graph storage.
    ///
    /// Supports heterogeneous nodes (with optional embeddings) and typed edges.
    /// Ideal for agentic memory, knowledge graphs, and entity-relationship storage.
    Graph {
        /// Optional vector dimension for node embeddings.
        dimension: Option<usize>,
        /// Distance metric for similarity (if embeddings are used).
        metric: DistanceMetric,
        /// Graph schema (strict or schemaless).
        schema: GraphSchema,
    },
}

impl Default for CollectionType {
    fn default() -> Self {
        Self::Vector {
            dimension: 768,
            metric: DistanceMetric::Cosine,
            storage_mode: StorageMode::Full,
        }
    }
}

impl CollectionType {
    /// Returns true if this is a metadata-only collection.
    #[must_use]
    pub const fn is_metadata_only(&self) -> bool {
        matches!(self, Self::MetadataOnly)
    }

    /// Returns the dimension if this is a vector collection.
    #[must_use]
    pub fn dimension(&self) -> Option<usize> {
        match self {
            Self::Vector { dimension, .. } => Some(*dimension),
            Self::Graph { dimension, .. } => *dimension,
            Self::MetadataOnly => None,
        }
    }

    /// Returns true if this is a graph collection.
    #[must_use]
    pub const fn is_graph(&self) -> bool {
        matches!(self, Self::Graph { .. })
    }

    /// Returns the graph schema if this is a graph collection.
    #[must_use]
    pub fn graph_schema(&self) -> Option<&GraphSchema> {
        match self {
            Self::Graph { schema, .. } => Some(schema),
            _ => None,
        }
    }
}

pub(crate) use super::runtime_limits::RuntimeLimits;

// === LOCK ORDERING ===
// All code acquiring multiple locks on Collection MUST follow this order.
// Acquiring in any other order risks deadlock under concurrent access.
//
// Canonical order (acquire lower numbers first):
//   1. config            (taken with no other collection lock held; every
//                          unit test checks it — `lock_audit::ConfigLock`)
//   1a. text_wal         (BM25 WAL append + apply vs the BM25 snapshot;
//                          see below)
//   1b. payload_mirror   (held while acquiring 2 and 3 during the lazy build)
//   1c. node_locks       (every row write, from its first store through
//                          its sparse vectors, and every delete; a graph's
//                          writes that may change its nodes; a vector
//                          collection's payload write to its rows; held
//                          while acquiring 2, 3 and 9 —
//                          collection/core/size.rs)
//   2. vector_storage
//   3. payload_storage
//   3b. edge_wal_lock    (see below — sometimes nested inside 2 and 3,
//                          sometimes acquired alone)
//   4. pq_cache
//   5. pq_quantizer → pq_training_buffer
//   6. secondary_indexes
//   7. property_index / range_index         (any order among themselves)
//   7. label_index / graph_range_indexes    (never both held; see
//                                            docs/CONCURRENCY_MODEL.md)
//   8. (reserved — edge_store now uses internal sharded locking)
//   9. sparse_indexes
//   9a. sparse_wal      (the append lock of the sparse WALs; only under 9,
//                        held exclusively)
//  10. (reserved — the collection-level delta buffer is removed)
//  11. deferred_indexer / async_index_builder (internal locks)
//  12. stats_io_mutex                         (disk I/O only, no other lock held)
//
// The HNSW index's own locks (`HnswIndex::publishing`, then `inner`, then
// the graph's) come after `vector_storage` (2): a delete removes from the
// index while holding the storage write guard, and a merge into the index
// (`Collection::index_current`) inserts each chunk while holding the storage
// read guard. No path takes `vector_storage` while holding an index lock.
// That merge holds the read guard for one chunk's read and insert, and a
// writer waits that long: on average 529 ms (95% CI 511-548 ms) for 256
// distinct 768-d vectors into a 10K-point Cosine collection, timed inside
// `index_current` from taking the guard to releasing it
// (`merge_chunk_hold_benchmark`, needs `internal-bench`; 2026-10-31, 10
// samples on a shared 4-vCPU cloud sandbox, not the reference machine). A
// mean, not a bound: it grows with the dimension and with the graph.
//
// Rayon: no job on a rayon pool takes any of these locks, and no thread
// holding one waits on the global pool; parallel work over guarded data runs
// on `pools::on_guarded_pool`. `crate::lock_audit` (these fields' lock
// types) checks both in every unit test. See `docs/CONCURRENCY_MODEL.md`,
// "Collection locks and rayon".
//
// `edge_wal_lock` (3b) has two call patterns, both consistent with
// 2 → 3 → 3b:
//   - `add_edge`/`add_edges_batch` (collection/core/graph_api.rs) acquire it
//     WHILE STILL HOLDING the read guards of `vector_storage` and
//     `payload_storage`, taken in that order (see those functions' rustdoc
//     for the concurrency guarantee this gives —
//     `docs/CONCURRENCY_MODEL.md`'s "Collection-level lock order" section
//     has the full narrative).
//   - `remove_edge` and the delete-cascade path
//     (collection/core/crud_read_delete.rs) acquire it ALONE, with no other
//     collection lock held (the delete path has already dropped its
//     storage write guards by the time it reaches the cascade).
// Neither path ever acquires `vector_storage` or `payload_storage` while
// already holding `edge_wal_lock` — the order stays acyclic.
//
// `text_wal` (1a) is taken shared by every BM25 change, across its WAL
// append and its in-memory apply, always with no collection lock held
// (`Collection::text_wal_shared` checks it in every unit test): by a write's
// payload effects once its storage guards are released; by every row write
// and by a delete before their node locks and storage guards (1c, 2, 3, 4,
// 7, 9), which they then take under it and release before they release
// `text_wal` (`Collection::write_rows`). `flush_full` takes it
// exclusively, holding no other collection lock, across the BM25 snapshot
// and the WAL truncate; a graph's flush reads the payload log position it
// records beforehand, under `payload_storage` (3) alone. So a write waiting
// for that snapshot holds no guard a reader or another writer waits on.
// Nothing else is taken while it is held but what a row write or a delete
// takes after it and the BM25 index's own locks.

/// Vector + payload storage, quantization caches and the columnar mirror.
///
/// Concern cluster **storage** of `Collection` (R1.1 of the god-object split,
/// EPIC #1384). Grouping is a pure declaration/access-path change: no lock is
/// added, removed, merged, or re-ordered — the runtime acquisition order is
/// dictated by code, never by field placement. Lock-order positions of the
/// individual fields are preserved verbatim below.
///
/// `Clone` for the same reason `Collection` is: every field is an `Arc`, so a
/// clone shares state and stays cheap.
#[derive(Clone)]
pub(crate) struct StorageState {
    /// Path to the collection data.
    pub(super) path: PathBuf,

    /// Collection configuration.
    ///
    /// Lock order position: **1** — taken with no other collection lock
    /// held, which [`ConfigLock`](crate::lock_audit::ConfigLock) checks in
    /// every unit test.
    pub(super) config: Arc<crate::lock_audit::ConfigLock<CollectionConfig>>,

    /// Vector storage (on-disk, memory-mapped).
    ///
    /// Lock order position: **2**.
    pub(super) vector_storage: Arc<RwLock<MmapStorage>>,

    /// Payload storage (on-disk, log-structured).
    ///
    /// Lock order position: **3**.
    pub(super) payload_storage: Arc<RwLock<LogPayloadStorage>>,

    /// A graph's node locks: what keeps its size exact while its payload
    /// writes and vector writes run beside each other
    /// (`collection/core/size.rs`). Taken before either store's guard.
    ///
    /// Lock order position: **1c**.
    pub(super) node_locks: Arc<crate::collection::core::NodeLocks>,

    /// Which ids `vector_storage` and `payload_storage` hold, readable
    /// without their guards: what a graph's write reads of the store it does
    /// not write, under its node locks (`collection/core/size.rs`).
    pub(super) held_vector_ids: crate::storage::HeldVectorIds,
    pub(super) held_payload_ids: crate::storage::HeldPayloadIds,

    /// The collection's size — what `len`, `is_empty` and
    /// `config().point_count` read — kept exact by every write under the
    /// storage guards it holds (`collection/core/size.rs`). Lock-free: it
    /// takes no lock-order position, and the in-memory
    /// `CollectionConfig::point_count` is not maintained beside it.
    pub(super) size: Arc<std::sync::atomic::AtomicUsize>,

    /// HNSW index for fast approximate nearest neighbor search.
    pub(super) index: Arc<HnswIndex>,

    /// BM25 index for full-text search.
    pub(super) text_index: Arc<Bm25Index>,

    /// Orders BM25 changes against the BM25 snapshot: a write holds it
    /// shared from appending its changes to the BM25 WAL through applying
    /// them in memory, and `flush_full` holds it exclusively from
    /// serializing the index through truncating the WAL, so no change is in
    /// neither — appended before the truncate but applied after the
    /// snapshot (`Collection::flush_bm25_index`). A delete takes it before
    /// its node locks and storage guards, so it never waits for a snapshot
    /// holding them.
    ///
    /// Lock order position: **1a**.
    pub(super) text_wal: Arc<RwLock<WalAppender>>,

    /// PQ quantized vectors cache (for ProductQuantization storage mode).
    ///
    /// Lock order position: **4**.
    pub(super) pq_cache: Arc<RwLock<HashMap<u64, PQVector>>>,

    /// Trained ProductQuantizer (lazy-trained on first inserted vectors).
    ///
    /// Lock order position: **5** (`pq_quantizer` → `pq_training_buffer`).
    pub(super) pq_quantizer: Arc<RwLock<Option<ProductQuantizer>>>,

    /// Buffer of first vectors used to train PQ codebooks.
    /// Stores `(point_id, vector)` so trained quantizers can backfill cache entries.
    ///
    /// Lock order position: **5** (`pq_quantizer` → `pq_training_buffer`).
    pub(super) pq_training_buffer: Arc<RwLock<VecDeque<PqTrainingSample>>>,

    /// Columnar mirror of top-level scalar payload fields (`ColumnStore`).
    ///
    /// Lazily built when full-scan debt warrants it; consulted by
    /// `dispatch_metadata_filter` before the JSON scan fallback.
    /// Lock order position: **1b** — held while acquiring `vector_storage`
    /// (2) and `payload_storage` (3) during the lazy build; mutation hooks
    /// and queries acquire it with no other collection lock held.
    pub(crate) payload_mirror: Arc<crate::collection::payload_mirror::PayloadMirror>,
}

/// Graph node/edge indexes, advisors and the edge store.
///
/// Concern cluster **graph** of `Collection` (R1.1, EPIC #1384). See
/// [`StorageState`] for the lock-order-preservation rationale.
///
/// Shared as a single `Arc<GraphStore>` handle from `Collection` (R1.2b,
/// EPIC #1384) so graph state can later be shared with `GraphCollection`
/// without an exclusive move; the `Arc` carries the `Clone` for `Collection`,
/// so this struct itself no longer derives `Clone`.
pub(crate) struct GraphStore {
    /// Property index for O(1) equality lookups on graph nodes (EPIC-009).
    ///
    /// Lock order position: **7**.
    pub(super) property_index: Arc<RwLock<PropertyIndex>>,

    /// Set by every `property_index` mutation (all DDL: create/drop), cleared
    /// by the flush that persisted it — `flush()` was rewriting
    /// `property_index.bin` on every call, changed or not.
    pub(super) property_index_dirty: std::sync::atomic::AtomicBool,

    /// `range_index`'s twin of `property_index_dirty`.
    pub(super) range_index_dirty: std::sync::atomic::AtomicBool,

    /// Label index for O(1) label-based node lookups (Issue #486).
    ///
    /// Maps label names to `RoaringBitmap` of node IDs, enabling
    /// `find_start_nodes()` to skip the O(N) full scan when a MATCH
    /// pattern specifies node labels like `(n:Person)`.
    ///
    /// Lock order position: **7** (same as `property_index` / `range_index`).
    pub(super) label_index: Arc<RwLock<LabelIndex>>,

    /// Range index for O(log n) range queries on graph nodes (EPIC-009).
    ///
    /// Lock order position: **7**.
    pub(super) range_index: Arc<RwLock<RangeIndex>>,

    /// Graph node property range indexes keyed by `"label.property"` (EPIC-047).
    ///
    /// Derived from the node payloads like `label_index`: maintained on every
    /// payload write and delete path that maintains the label index, and
    /// rebuilt from the stored payloads on open
    /// (`core/graph_property_index_wiring.rs`). A MATCH range predicate uses
    /// an existing index as its whole candidate set.
    /// Lock order position: **7** (same tier as `property_index` / `range_index`;
    /// never held together with `label_index`).
    pub(crate) graph_range_indexes: Arc<RwLock<HashMap<String, CompositeRangeIndex>>>,

    /// Concurrent edge store for knowledge graph relationships (EPIC-015).
    ///
    /// Uses sharded internal locking (256 shards) — no outer `RwLock` needed.
    /// Lock order position **8** is now managed internally by `ConcurrentEdgeStore`.
    pub(super) edge_store: Arc<ConcurrentEdgeStore>,

    /// Serializes edge-WAL append + edge-store apply pairs so the WAL order
    /// always equals the apply order (replay resolves id collisions exactly
    /// like live execution) and concurrent appends cannot interleave one
    /// entry's bytes.
    ///
    /// Lock order position: **3b**. `add_edge`/`add_edges_batch` acquire it
    /// while still holding the read guards of `vector_storage` (2) and
    /// `payload_storage` (3), so a concurrent `delete()` of an endpoint —
    /// which needs their WRITE guards — blocks until the edge write
    /// finishes (see those functions' rustdoc in
    /// `collection/core/graph_api.rs`). `remove_edge`
    /// and the delete-cascade path acquire it alone, with no other
    /// collection lock held. The edge store's internal `edge_ids → shards`
    /// chain is acquired while holding it in both cases.
    ///
    /// It is the append lock of `edges.wal` (`index/wal_appender.rs`): an
    /// append that fails is cut back off the file under it. A flush holds
    /// it while it copies the edge store and reads the length of the WAL's
    /// acknowledged entries, releases it to write the snapshot, and takes
    /// it again to drop those entries (`Collection::flush_edge_store`).
    pub(super) edge_wal_lock: Arc<WalAppender>,
    /// Claimed by a flush from its copy of the edge store to the drop of
    /// the WAL entries the snapshot holds, so two flushes never interleave
    /// their snapshots and their drops: one that finds it claimed leaves
    /// the snapshot to the other — the WAL holds every acknowledged change
    /// durably. A flag, not a lock: nothing waits on it.
    pub(super) edge_snapshot: Arc<std::sync::atomic::AtomicBool>,
}

/// One TTL-stamped, `Arc`-shared snapshot of the collection's CBO
/// statistics (see `get_stats`): the `Arc` makes cache hits pointer clones
/// instead of deep histogram copies.
pub(crate) type SharedStatsCache =
    Arc<Mutex<Option<(std::sync::Arc<CollectionStats>, std::time::Instant)>>>;

/// Secondary/sparse payload indexes and the query-execution engine state.
///
/// Concern cluster **query** of `Collection` (R1.1, EPIC #1384). See
/// [`StorageState`] for the lock-order-preservation rationale.
#[derive(Clone)]
pub(crate) struct QueryState {
    /// Named sparse inverted indexes for sparse vector search (EPIC-062).
    /// Key is the sparse vector name (e.g., `""` for default, `"title"`, `"body"`).
    ///
    /// Lock order position: **9**.
    pub(super) sparse_indexes: Arc<RwLock<BTreeMap<String, SparseInvertedIndex>>>,

    /// Claimed by a flush while it compacts the sparse indexes, so two
    /// flushes never interleave their snapshots and their WAL rewrites: one
    /// that finds it claimed leaves the compaction to the other — the WALs
    /// hold every acknowledged change durably. A flag, not a lock: nothing
    /// waits on it.
    pub(super) sparse_snapshot: Arc<std::sync::atomic::AtomicBool>,

    /// The append lock of the WALs of this collection's sparse indexes
    /// (`index/wal_appender.rs`): an append that fails is cut back off its
    /// file under it, and a batch that one index's WAL refuses is taken
    /// back off the others.
    ///
    /// Lock order position: **9a**, only ever taken under `sparse_indexes`
    /// held exclusively.
    pub(super) sparse_wal: Arc<WalAppender>,

    /// Secondary indexes for metadata payload fields.
    ///
    /// Lock order position: **6**.
    pub(super) secondary_indexes: Arc<RwLock<HashMap<String, SecondaryIndex>>>,

    /// Scalar `ORDER BY <field>` index advisor (EPIC-081 phase 3a).
    ///
    /// Records eligible `ORDER BY` queries that fell back to the exhaustive
    /// sort because the sort field lacks a fully-covering secondary index, so
    /// an operator can be advised to create one. Recommendation-only — never
    /// mutates an index or a query result. A query-execution concern (reached
    /// by the generic `ORDER BY` scan on any collection kind), not graph state
    /// — reclassified out of `GraphStore` (then `GraphState`) here (R1.2a,
    /// EPIC #1384).
    ///
    /// Lock order position: **7** (acquired standalone; no other collection
    /// lock is held while it is held).
    pub(crate) order_by_advisor: Arc<RwLock<OrderByIndexAdvisor>>,

    /// Query planner for cost-based optimization (EPIC-046).
    pub(crate) query_planner: Arc<QueryPlanner>,

    /// Query parse cache for amortizing repeated query parsing (P1-A).
    pub(crate) query_cache: Arc<QueryCache>,

    /// Cached CBO statistics with TTL (avoids O(n) scan per query).
    pub(crate) cached_stats: SharedStatsCache,

    /// Guards read → modify → write cycles on `collection.stats.json`.
    ///
    /// Lock order position: **12** (after `deferred_indexer`/`async_index_builder`
    /// at 11). Protects only disk I/O — no other lock is held while this one is
    /// held, so it cannot participate in a deadlock chain.
    pub(super) stats_io_mutex: Arc<Mutex<()>>,
}

/// Monotonic generation counters that gate compiled-plan cache invalidation
/// (`write_generation`, `analyze_generation`), plus the flush-threshold
/// counter `inserts_since_last_hnsw_save` (HNSW save cadence, consumed by
/// `flush()`).
///
/// Concern cluster **generations** of `Collection` (R1.1, EPIC #1384). These
/// are lock-free atomics; grouping them changes no synchronization.
#[derive(Clone)]
pub(crate) struct GenerationCounters {
    /// Monotonic write generation counter (CACHE-01).
    ///
    /// Incremented once per mutation batch (upsert, `upsert_bulk`, `upsert_metadata`, delete).
    /// Used by `CompiledPlanCache` to invalidate cached query plans when collection data changes.
    /// `Arc` because `Collection` is `Clone` and all clones must share the same counter.
    pub(crate) write_generation: Arc<std::sync::atomic::AtomicU64>,

    /// Monotonic analyze generation counter (issue #608).
    ///
    /// Incremented every time `ANALYZE` produces fresh `CollectionStats`.
    /// Threaded into the compiled plan cache key so that running `ANALYZE`
    /// alone (without any subsequent mutation) invalidates plans whose cost
    /// estimates were derived from pre-analyze heuristics.
    ///
    /// Stored behind `Arc` for the same reason as `write_generation`.
    pub(crate) analyze_generation: Arc<std::sync::atomic::AtomicU64>,

    /// Tracks inserts since the last HNSW index save (Issue #423 Component 3).
    ///
    /// When this counter exceeds `HNSW_SAVE_THRESHOLD`, `flush()` saves the
    /// HNSW graph as a safety measure. `flush_full()` always saves and resets.
    pub(crate) inserts_since_last_hnsw_save: Arc<std::sync::atomic::AtomicU64>,
}

/// Streaming ingestion and deferred/async/auto indexing.
///
/// Concern cluster **streaming** of `Collection` (R1.1, EPIC #1384). Three of
/// the five fields are `#[cfg(feature = "persistence")]`; the cfg attributes
/// stay on the individual fields so the struct compiles (and derives `Clone`)
/// under both `--features persistence` and `--no-default-features`. See
/// [`StorageState`] for the lock-order-preservation rationale.
#[derive(Clone)]
pub(crate) struct StreamingState {
    /// Streaming ingestion handle (STREAM-01).
    ///
    /// `None` when streaming is not configured. Wrapped in `RwLock` so that
    /// the ingester can be lazily initialized or swapped at runtime.
    ///
    /// Future: wire StreamIngester creation into collection open/config (STREAM-01)
    ///
    /// `enable_streaming()` initialises this field at runtime. A future pass should
    /// persist `StreamingConfig` in `CollectionConfig` and restore it on `open`.
    #[cfg(feature = "persistence")]
    pub(super) stream_ingester: Arc<RwLock<Option<StreamIngester>>>,

    /// Deferred indexer for high-throughput sequential inserts (US-366).
    ///
    /// `None` when deferred indexing is not configured. When `Some`, inserts
    /// are buffered and batch-merged into the HNSW index at threshold.
    ///
    /// Built from the config when the collection is assembled. A shared slot,
    /// so that `apply_advanced_config` can install one into a collection
    /// running none and every clone sees it (the registry's included); it
    /// never replaces a live one — see [`PendingReopen`]. Read lock-free with
    /// `load()` on the write and search paths.
    ///
    /// Lock order position: **11** (after `sparse_indexes` at 9).
    ///
    /// [`PendingReopen`]: crate::collection::streaming::PendingReopen
    #[cfg(feature = "persistence")]
    pub(crate) deferred_indexer: Arc<ArcSwapOption<DeferredIndexer>>,

    /// Async index builder for bulk insert V2 (Issue #488).
    ///
    /// `None` when not configured. When `Some`, buffers vectors during
    /// bulk import and flushes them to the HNSW index via
    /// `HnswIndex::insert_batch_parallel`.
    ///
    /// Same slot contract as `deferred_indexer`.
    ///
    /// Lock order position: **11** (same tier as `deferred_indexer`).
    pub(crate) async_index_builder: Arc<ArcSwapOption<AsyncIndexBuilder>>,

    /// Runtime-only auto-reindex manager (Wave 3 Commit 9).
    ///
    /// `None` by default. Attached via
    /// [`VectorCollection::attach_auto_reindex`] after the collection is
    /// opened. **Not persisted** to `config.json` — each caller must
    /// re-attach after every [`Database::open`](crate::Database::open) to
    /// avoid the `Duration` serde round-trip problem and the associated
    /// schema version bump.
    ///
    /// When attached, the bulk upsert hot path (see `crud_bulk.rs`) calls
    /// [`AutoReindexManager::should_reindex`](crate::collection::auto_reindex::AutoReindexManager::should_reindex)
    /// after a successful batch. A `true` result is surfaced via
    /// `tracing::info!` — automatic reconstruction is out of scope for
    /// Wave 3 and is left to the caller or a background task.
    ///
    /// Lock order position: **11** (same tier as `deferred_indexer` /
    /// `async_index_builder`).
    ///
    /// [`VectorCollection::attach_auto_reindex`]: crate::VectorCollection::attach_auto_reindex
    pub(crate) auto_reindex:
        Arc<RwLock<Option<Arc<crate::collection::auto_reindex::AutoReindexManager>>>>,
}

/// Query-execution guard-rails and the runtime ingest/search limits.
///
/// Concern cluster **runtime** of `Collection` (R1.1, EPIC #1384).
///
/// **Split criterion vs [`QueryState`]**: this cluster holds
/// *operator-facing, config-driven runtime limits* — values pushed in from
/// the outside (`update_guardrails`, [`VelesConfig::limits`](crate::config::VelesConfig)
/// at registration time) that bound what the engine is *allowed* to do.
/// [`QueryState`] holds the *internal query-execution machinery* (indexes,
/// planner, caches, stats) — state the engine builds and consults itself to
/// decide *how* to execute. Limits change via configuration; engine state
/// changes via execution.
#[derive(Clone, Default)]
pub(crate) struct RuntimeGuards {
    /// Guard-rails for query execution (EPIC-048).
    pub(crate) guard_rails: Arc<GuardRails>,

    /// Runtime ingest/search limits pushed from the live
    /// [`VelesConfig::limits`](crate::config::LimitsConfig) at `Database`
    /// registration time (parity item E).
    ///
    /// Defaults to the permissive [`RuntimeLimits::default`] so direct
    /// `Collection::create`/`open` callers are unaffected; the `Database`
    /// registration paths overwrite it via [`Collection::set_runtime_limits`].
    /// `Arc<RwLock<_>>` so every `Collection` clone shares the same value and
    /// the setter can run after the registry has cloned the collection.
    /// **Not persisted** — re-pushed on every open.
    pub(crate) runtime_limits: Arc<RwLock<RuntimeLimits>>,

    /// The [`SearchQuality`](crate::SearchQuality) an unqualified `search()`
    /// uses, pushed from `VelesConfig::search` at registration time (#2087).
    ///
    /// Deliberately NOT a field of [`RuntimeLimits`]: a default is not a limit,
    /// and that struct's contract is the three values `validate()` enforces.
    /// Nothing reads both in one call either -- `search()` reads this,
    /// `enforce_perfect_mode_limit` reads the other -- so the second lock costs
    /// no acquisition on any path.
    ///
    /// Defaults to [`SearchQuality::Balanced`], which is what both index
    /// implementations hard-code, so a direct `Collection::create`/`open`
    /// caller sees no change. **Not persisted** -- re-pushed on every open.
    ///
    /// [`SearchQuality::Balanced`]: crate::SearchQuality::Balanced
    pub(crate) runtime_search_quality: Arc<RwLock<crate::SearchQuality>>,

    /// The `search.max_results` ceiling pushed from `VelesConfig::search` at
    /// `Database` registration time (#2591): the maximum row count a single
    /// caller-visible search or query may hand back.
    ///
    /// `None` is the uncapped state a direct `Collection::create`/`open`
    /// caller keeps — same "permissive default" contract as
    /// [`RuntimeLimits`], and why the field is an `Option` rather than a bare
    /// `usize` (`usize::default()` would cap everything at zero rows). The
    /// `Database` registration paths overwrite it via
    /// [`Collection::set_runtime_max_results`]. `Arc<RwLock<_>>` so every
    /// `Collection` clone shares the same value and the setter can run after
    /// the registry has cloned the collection. **Not persisted** — re-pushed
    /// on every open.
    pub(crate) runtime_max_results: Arc<RwLock<Option<usize>>>,

    /// Where completed writes are reported (`DatabaseObserver::on_upsert`),
    /// set once at `Database` registration when the database has an
    /// observer. Empty for a direct `Collection::create`/`open` caller, which
    /// then reports nothing. See [`super::write_telemetry`].
    pub(crate) upsert_reporter: super::write_telemetry::UpsertReporterSlot,
}

/// A collection of vectors with associated metadata.
///
/// Internal executor type — external callers should use `VectorCollection`,
/// `GraphCollection`, or `MetadataCollection` instead.
///
/// The ~39 shared fields are grouped into six concern sub-structs
/// ([`StorageState`], [`GraphStore`], [`QueryState`], [`GenerationCounters`],
/// [`StreamingState`], [`RuntimeGuards`]) as the foundation of the god-object
/// split (R1.1 of EPIC #1384). This is a pure structural regrouping: the lock
/// ordering documented above is unchanged (no lock added, removed, merged, or
/// re-ordered), every field keeps its original visibility and `cfg`, and the
/// public API is untouched.
#[derive(Clone)]
pub(crate) struct Collection {
    /// Vector + payload storage, quantization caches and columnar mirror.
    pub(crate) storage: StorageState,

    /// Graph node/edge indexes, advisors and the edge store.
    ///
    /// Held as a shared `Arc<GraphStore>` (R1.2b) so the same graph state can
    /// be handed to `GraphCollection` without an exclusive move. Field access
    /// (`self.graph.<field>`) is unchanged — it resolves through the `Arc`'s
    /// `Deref`; every inner field is itself `Arc`-wrapped, so nothing is
    /// deep-copied.
    pub(crate) graph: Arc<GraphStore>,

    /// Secondary/sparse payload indexes and query-execution engine state.
    pub(crate) query: QueryState,

    /// Monotonic generation counters for plan-cache invalidation.
    pub(crate) generations: GenerationCounters,

    /// Streaming ingestion and deferred/async/auto indexing.
    pub(crate) streaming: StreamingState,

    /// Query-execution guard-rails and runtime ingest/search limits.
    pub(crate) runtime: RuntimeGuards,
}

impl Collection {
    /// Returns a reference to the named sparse indexes lock (EPIC-062 sparse integration).
    #[cfg(test)]
    pub(crate) fn sparse_indexes(&self) -> &Arc<RwLock<BTreeMap<String, SparseInvertedIndex>>> {
        &self.query.sparse_indexes
    }

    /// Returns the current write generation counter.
    ///
    /// The counter starts at 0 and increments once per mutation batch.
    #[must_use]
    pub(crate) fn write_generation(&self) -> u64 {
        self.generations
            .write_generation
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Returns the current analyze generation counter (issue #608).
    ///
    /// Starts at 0 and increments each time `ANALYZE` is run against the
    /// collection. Threaded through the compiled plan cache key so that the
    /// cache invalidates when calibrated stats change, even when no data
    /// mutation has bumped `write_generation`.
    #[must_use]
    pub(crate) fn analyze_generation(&self) -> u64 {
        self.generations
            .analyze_generation
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Bumps the analyze generation counter (issue #608).
    ///
    /// Called by `Database::analyze_collection` after fresh stats are
    /// persisted. Uses `Relaxed` ordering because the cache key is rebuilt
    /// on every query dispatch; observing a slightly stale counter on a
    /// concurrent reader at most causes one extra cache miss (self-healing).
    pub(crate) fn bump_analyze_generation(&self) {
        self.generations
            .analyze_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Extracts all string values from a JSON payload for text indexing.
    pub(crate) fn extract_text_from_payload(payload: &serde_json::Value) -> String {
        crate::collection::text_utils::extract_text(payload)
    }

    /// Attaches an [`AutoReindexManager`](crate::collection::auto_reindex::AutoReindexManager)
    /// and records its config for persistence (schema v2 — W2).
    ///
    /// Replaces any previously attached manager. The manager is consulted by
    /// the bulk upsert hot path after every successful batch and can be
    /// queried externally via [`Self::auto_reindex_manager`] or
    /// [`Self::check_auto_reindex_divergence`].
    ///
    /// The manager's config is mirrored into [`CollectionConfig::auto_reindex_config`]
    /// so the next `save_config` persists it; the manager is then restored
    /// automatically on the following [`Collection::open`] without a manual
    /// re-attach.
    pub(crate) fn attach_auto_reindex(
        &self,
        manager: Arc<crate::collection::auto_reindex::AutoReindexManager>,
    ) {
        // Mirror the policy into the persisted config first (config lock
        // released before the auto_reindex lock at position 11 is taken).
        self.storage.config.write().auto_reindex_config = Some(manager.config());
        *self.streaming.auto_reindex.write() = Some(manager);
    }

    /// Detaches the currently attached auto-reindex manager, if any.
    ///
    /// Subsequent bulk upserts will no longer consult the manager. Returns
    /// the previously attached manager so callers can drop or reuse it. Also
    /// clears the persisted [`CollectionConfig::auto_reindex_config`] so a
    /// subsequent `save_config` does not re-restore it on the next open.
    pub(crate) fn detach_auto_reindex(
        &self,
    ) -> Option<Arc<crate::collection::auto_reindex::AutoReindexManager>> {
        self.storage.config.write().auto_reindex_config = None;
        self.streaming.auto_reindex.write().take()
    }

    /// Returns a clone of the currently attached auto-reindex manager, if any.
    ///
    /// External consumers use this to inspect the manager state, register
    /// their own event callbacks, or trigger a manual reindex.
    #[must_use]
    pub(crate) fn auto_reindex_manager(
        &self,
    ) -> Option<Arc<crate::collection::auto_reindex::AutoReindexManager>> {
        self.streaming.auto_reindex.read().as_ref().map(Arc::clone)
    }

    /// Returns a [`DivergenceCheck`](crate::collection::auto_reindex::DivergenceCheck)
    /// from the attached manager, or `None` if no manager is attached.
    ///
    /// Uses the collection's current persisted HNSW params, the live vector
    /// count, and the configured dimension. Callers that want to force a
    /// particular parameter set should use the manager directly via
    /// [`Self::auto_reindex_manager`].
    ///
    /// This method is a read-only query — it does not trigger any state
    /// transition on the manager.
    #[must_use]
    pub(crate) fn check_auto_reindex_divergence(
        &self,
    ) -> Option<crate::collection::auto_reindex::DivergenceCheck> {
        let manager = self.auto_reindex_manager()?;
        let (params, size, dimension) = self.auto_reindex_inputs();
        Some(manager.check_divergence(&params, size, dimension))
    }

    /// Notifies the attached auto-reindex manager after a successful bulk
    /// upsert, surfacing a `tracing::info!` event when the manager reports
    /// that a reindex would be beneficial.
    ///
    /// Silently no-ops when no manager is attached. Does not block the
    /// hot path — the only cost is three `parking_lot::RwLock::read()`
    /// calls when a manager is attached, and zero syscalls when it is not.
    ///
    /// This method intentionally does NOT trigger automatic reindex
    /// reconstruction: the runtime-only attachment model leaves that
    /// decision to the caller. External consumers can wire their own
    /// reindex pipeline on top of [`Self::auto_reindex_manager`].
    pub(crate) fn notify_auto_reindex_after_bulk(&self) {
        let Some(manager) = self.auto_reindex_manager() else {
            return;
        };
        let (params, size, dimension) = self.auto_reindex_inputs();
        if manager.should_reindex(&params, size, dimension) {
            tracing::info!(
                collection = %self.storage.config.read().name,
                current_size = size,
                dimension = dimension,
                "auto-reindex manager reports divergence — reindex recommended"
            );
        }
    }

    /// Gathers the three inputs `AutoReindexManager` needs from the
    /// collection: current HNSW params (persisted in config, falling back
    /// to the engine default when unset), live vector count, and the
    /// configured vector dimension.
    ///
    /// Extracted as a helper so [`Self::check_auto_reindex_divergence`]
    /// and [`Self::notify_auto_reindex_after_bulk`] share the same source
    /// of truth instead of drifting.
    fn auto_reindex_inputs(&self) -> (crate::index::hnsw::HnswParams, usize, usize) {
        let config = self.storage.config.read();
        let params = config.hnsw_params.unwrap_or_default();
        let dimension = config.dimension;
        drop(config);
        let size = self.storage.vector_storage.read().len();
        (params, size, dimension)
    }
}
