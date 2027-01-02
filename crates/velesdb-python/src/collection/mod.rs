//! Collection module for VelesDB Python bindings.
//!
//! Split into focused sub-modules:
//! - `search` — search methods (dense, sparse, hybrid, batch, multi-query)
//! - `query` — VelesQL query/match/explain methods
//! - `mutation` — upsert, delete, flush, stream_insert
//! - `index` — index CRUD (property, range)
//! - `view` — construction from core's `AnyCollection`, and the reads core
//!   dispatches by kind
//!
//! Note: Multiple `#[pymethods]` impl blocks across sub-modules are intentional.
//! PyO3 >= 0.21 supports this natively via inventory-based method registration.
//! rust-analyzer may incorrectly flag `PyMethods` trait conflicts — verify with `cargo build`.

mod dataframe;
mod index;
mod mutation;
pub(crate) mod query;
pub(crate) mod scroll;
mod search;
pub(crate) mod search_options;
mod view;

// The search quality parser, shared with `velesdb.validate_search_quality`.
pub(crate) use search::parse_search_quality;

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};
use velesdb_core::{
    AnyCollection, Condition, Database as CoreDatabase, Filter,
    FusionStrategy as CoreFusionStrategy, GatedRead, QueryOperationKind, SearchResult,
    VectorCollection as CoreCollection,
};

/// Default fusion strategy when none is specified by the caller.
const DEFAULT_FUSION: CoreFusionStrategy = CoreFusionStrategy::RRF { k: 60 };

/// A `search_request` parsed off the Python objects, ready to route once the
/// GIL is released: which query vectors it carries and how to run them.
pub(crate) struct SearchPlan<'a> {
    pub(crate) dense: Option<Vec<f32>>,
    pub(crate) sparse: Option<velesdb_core::sparse_index::SparseVector>,
    pub(crate) top_k: usize,
    pub(crate) filter: Option<&'a Filter>,
    pub(crate) sparse_index_name: Option<&'a str>,
    /// Hybrid dense+sparse only; [`Self::ensure_knobs_apply`] refuses it on
    /// any other path.
    pub(crate) fusion: Option<&'a CoreFusionStrategy>,
    /// Dense-only tuning knobs; [`Self::ensure_knobs_apply`] refuses them
    /// with a sparse vector.
    pub(crate) ef_search: Option<usize>,
    pub(crate) quality: Option<&'a velesdb_core::SearchQuality>,
}

impl SearchPlan<'_> {
    /// Refuses a knob the path this plan takes would not apply, rather than
    /// run the search without it.
    ///
    /// Core's sparse and hybrid searches (`sparse_search`,
    /// `hybrid_sparse_search_filtered`) take no `ef` or quality, so those
    /// tune a dense-only search alone; `fusion` combines the two branches of
    /// a hybrid search and means nothing on a single-branch one.
    fn ensure_knobs_apply(&self) -> PyResult<()> {
        use pyo3::exceptions::PyValueError;

        let has_sparse = self.sparse.is_some();
        if has_sparse && (self.ef_search.is_some() || self.quality.is_some()) {
            return Err(PyValueError::new_err(
                "ef_search and quality tune a dense-only search; the sparse and \
                 hybrid searches take neither, so drop them or the sparse_vector",
            ));
        }
        if self.fusion.is_some() && !(has_sparse && self.dense.is_some()) {
            return Err(PyValueError::new_err(
                "fusion applies to a hybrid search only: set both vector and \
                 sparse_vector, or drop fusion",
            ));
        }
        Ok(())
    }
}

/// The caller identity a read forwards to the database's read gate.
///
/// Caller-supplied, so only meaningful when a trusted embedder forwards a
/// verified identity (local-SDK trust boundary): the gate authorizes against
/// it but cannot itself authenticate the caller.
#[derive(Clone, Copy)]
pub(crate) struct ReadIdentity<'a> {
    pub(crate) principal: Option<&'a str>,
    pub(crate) tenant: Option<&'a str>,
}

/// A sparse-only or hybrid dense+sparse search the read gate has authorized.
struct SparseQuery<'a> {
    dense: Option<&'a [f32]>,
    sparse: &'a velesdb_core::sparse_index::SparseVector,
    top_k: usize,
    index_name: &'a str,
    fusion: &'a CoreFusionStrategy,
}

use velesdb_core::collection::streaming::{AsyncIndexBuilderConfig, DeferredIndexerConfig};

use crate::utils::opt_field;

/// Resolve a three-state override for `key`: an absent key leaves the field
/// unchanged (`None`), an explicit Python `None` clears it (`Some(None)`),
/// and any other value is built via `build` (`Some(Some(_))`).
fn three_state<T>(
    config: &Bound<'_, PyDict>,
    key: &str,
    build: impl Fn(&Bound<'_, PyAny>) -> PyResult<T>,
) -> PyResult<Option<Option<T>>> {
    match config.get_item(key)? {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(Some(None)),
        Some(v) => Ok(Some(Some(build(&v)?))),
    }
}

/// Build a `DeferredIndexerConfig` from a Python dict, overriding only the
/// keys present on top of the struct defaults.
fn deferred_from_dict(value: &Bound<'_, PyAny>) -> PyResult<DeferredIndexerConfig> {
    let dict = value.cast::<PyDict>()?;
    let mut cfg = DeferredIndexerConfig::default();
    if let Some(v) = opt_field(dict, "enabled")? {
        cfg.enabled = v;
    }
    if let Some(v) = opt_field(dict, "merge_threshold")? {
        cfg.merge_threshold = v;
    }
    if let Some(v) = opt_field(dict, "max_buffer_age_ms")? {
        cfg.max_buffer_age_ms = v;
    }
    Ok(cfg)
}

/// Build an `AsyncIndexBuilderConfig` from a Python dict, overriding only the
/// keys present on top of the struct defaults. `segment_count` accepts an int
/// or `None` and is stored as given: core reserves it and reads it nowhere —
/// a flush links on core's dedicated graph pool whatever it holds.
fn async_builder_from_dict(value: &Bound<'_, PyAny>) -> PyResult<AsyncIndexBuilderConfig> {
    let dict = value.cast::<PyDict>()?;
    let mut cfg = AsyncIndexBuilderConfig::default();
    if let Some(v) = opt_field(dict, "merge_threshold")? {
        cfg.merge_threshold = v;
    }
    if dict.get_item("segment_count")?.is_some() {
        cfg.segment_count = opt_field(dict, "segment_count")?;
    }
    Ok(cfg)
}

/// A vector collection in VelesDB.
///
/// Collections store vectors with optional metadata (payload) and support
/// efficient similarity search.
/// Real kind of the core collection behind the single Python `Collection`
/// facade. Vector-only operations use it to fail loud on graph/metadata
/// collections instead of silently returning empty results (F2.2).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CollectionKind {
    /// HNSW vector collection — supports vector search.
    Vector,
    /// Graph collection — edges and optional node embeddings.
    Graph,
    /// Metadata-only collection — payload/VelesQL, no vector search.
    Metadata,
}

impl CollectionKind {
    /// Human-readable label used in error messages.
    fn label(self) -> &'static str {
        match self {
            Self::Vector => "vector",
            Self::Graph => "graph",
            Self::Metadata => "metadata",
        }
    }
}

#[pyclass]
pub struct Collection {
    /// Core collection (cheap to clone — all fields are `Arc`-wrapped internally).
    pub(crate) inner: CoreCollection,
    /// The same collection as core dispatches it by kind: its size,
    /// emptiness and point reads come from here, so a graph counts and reads
    /// every stored node as core defines them (`AnyCollection::point_count`,
    /// `is_empty`, `get`), not only the nodes its vector view holds.
    any: AnyCollection,
    /// Shared handle to the owning database. `inner` is a *detached* collection
    /// leaf with no observer reference, so every search is routed back through
    /// this handle's control-plane read gate (`gated_search` / `authorize_read`)
    /// rather than hitting the leaf directly — restoring governance for the
    /// Python direct-search API (OSS direct-search gate).
    pub(crate) db: Arc<CoreDatabase>,
    /// Cached name to avoid acquiring `config` read lock on every `#[getter]` access.
    pub(crate) name: String,
    /// Real kind of the wrapped collection; guards vector-only methods.
    pub(crate) kind: CollectionKind,
}

impl Collection {
    /// Create a wrapper for a vector collection.
    pub fn new(inner: CoreCollection, db: Arc<CoreDatabase>, name: String) -> Self {
        Self {
            any: AnyCollection::Vector(inner.clone()),
            inner,
            db,
            name,
            kind: CollectionKind::Vector,
        }
    }

    /// Rejects a vector-only operation on a non-vector collection with a clear,
    /// actionable error instead of the silent empty result of F2.2.
    fn ensure_vector(&self) -> PyResult<()> {
        if self.kind == CollectionKind::Vector {
            return Ok(());
        }
        Err(pyo3::exceptions::PyValueError::new_err(format!(
            "vector search is not supported on the {} collection '{}'; \
             use execute_query() for VelesQL or the graph API instead",
            self.kind.label(),
            self.name
        )))
    }

    /// Dispatch to the correct search path based on which arguments are present.
    ///
    /// Every path is routed through the owning database's control-plane read
    /// gate first: dense-only / dense+filter reads map directly onto
    /// [`GatedRead::Dense`] and run via [`gated_search`](CoreDatabase::gated_search);
    /// sparse and hybrid-sparse reads have no `GatedRead` leaf, so they consult
    /// [`authorize_read`](CoreDatabase::authorize_read) and AND any observer
    /// scope filter into a post-filter (fail closed on deny, narrow on scope).
    fn dispatch_search(
        &self,
        plan: SearchPlan<'_>,
        identity: ReadIdentity<'_>,
    ) -> PyResult<Vec<SearchResult>> {
        use crate::collection_helpers::core_err;
        use pyo3::exceptions::PyValueError;

        // F2.2: vector search on a graph/metadata collection must fail loud,
        // not return an empty list.
        self.ensure_vector()?;
        plan.ensure_knobs_apply()?;

        let index_name = plan
            .sparse_index_name
            .unwrap_or(velesdb_core::sparse_index::DEFAULT_SPARSE_INDEX_NAME);
        // Hybrid dense+sparse honors a caller-supplied fusion strategy
        // (backlog #24); `ensure_knobs_apply` refused it on any other path.
        // Default preserves RRF k=60.
        let fusion = plan.fusion.unwrap_or(&DEFAULT_FUSION);

        match (plan.dense, plan.sparse) {
            // Dense-only / dense+filter: expressible as a governed `GatedRead`.
            (Some(d), None) => self
                .db
                .gated_search(
                    &self.name,
                    identity.principal,
                    identity.tenant,
                    GatedRead::Dense {
                        query: &d,
                        k: plan.top_k,
                        ef: plan.ef_search,
                        quality: plan.quality.cloned(),
                        filter: plan.filter,
                    },
                )
                .map_err(core_err),
            // Any path carrying a sparse vector: the gate has no sparse leaf, so
            // authorize the read (deny ⇒ Err, fail closed) then AND the observer
            // scope filter into a post-filter so a scoped read only narrows.
            (dense_opt, Some(s)) => {
                let query = SparseQuery {
                    dense: dense_opt.as_deref(),
                    sparse: &s,
                    top_k: plan.top_k,
                    index_name,
                    fusion,
                };
                self.run_gated_search(QueryOperationKind::VectorSearch, identity, |scope| {
                    self.run_sparse_gated(&query, plan.filter, scope.as_ref())
                })
            }
            (None, None) => Err(PyValueError::new_err(
                "At least one of 'vector' or 'sparse_vector' must be provided",
            )),
        }
    }

    /// Runs a sparse-only or hybrid dense+sparse search after the read gate has
    /// authorized it. Both run core's filtered leaf with the caller filter
    /// ANDed with any observer scope: hybrid dense+sparse pre-filters both
    /// fusion branches, sparse-only admits its hits by it.
    fn run_sparse_gated(
        &self,
        query: &SparseQuery<'_>,
        caller_filter: Option<&Filter>,
        scope_filter: Option<&Filter>,
    ) -> PyResult<Vec<SearchResult>> {
        use crate::collection_helpers::core_err;

        let SparseQuery {
            dense,
            sparse,
            top_k,
            index_name,
            fusion,
        } = *query;
        match dense {
            // Hybrid dense+sparse: filter BOTH branches before RRF fusion, like
            // core's `hybrid_sparse_search_filtered`. Post-filtering after fusion
            // can return fewer than k rows even when >= k points match, because
            // the fused top-k was computed over unfiltered candidates.
            Some(d) => {
                let combined = and_scope(caller_filter.cloned(), scope_filter.cloned());
                self.inner
                    .hybrid_sparse_search_filtered(
                        d,
                        sparse,
                        top_k,
                        index_name,
                        fusion,
                        combined.as_ref(),
                    )
                    .map_err(core_err)
            }
            // Sparse-only: the caller filter ANDed with any observer scope
            // admits the hits inside core's walk, so the best `top_k` matching
            // hits come back however far below the best they rank.
            None => {
                let combined = and_scope(caller_filter.cloned(), scope_filter.cloned());
                match combined {
                    Some(filter) => self
                        .inner
                        .sparse_search_with_filter(sparse, top_k, index_name, &filter),
                    None => self.inner.sparse_search(sparse, top_k, index_name),
                }
                .map_err(core_err)
            }
        }
    }

    /// Runs a search with no `GatedRead` leaf (sparse, text, batch,
    /// multi-query) through the database's read gate, which reports it to the
    /// observer once it completes. `read` gets the scope filter to AND into
    /// its search (`None` to run unmodified); a denial never runs it.
    fn run_gated_search<T>(
        &self,
        operation: QueryOperationKind,
        identity: ReadIdentity<'_>,
        read: impl FnOnce(Option<Filter>) -> PyResult<T>,
    ) -> PyResult<T> {
        self.db
            .run_gated_read(
                &self.name,
                operation,
                identity.principal,
                identity.tenant,
                read,
            )
            .map_err(crate::collection_helpers::core_err)?
    }

    /// Consults the read gate for a read that is not a search (point lookups,
    /// scrolls, graph reads), which the observer's `on_query` does not
    /// report. Returns the observer scope filter to AND into the read,
    /// `Ok(None)` to allow unmodified, or an `Err` when the read is denied
    /// (fail closed).
    ///
    /// `principal`/`tenant` are caller-supplied and only meaningful when a
    /// trusted embedder forwards a verified identity (local-SDK trust boundary):
    /// the gate authorizes against them but cannot itself authenticate the caller.
    fn authorize(
        &self,
        operation: QueryOperationKind,
        principal: Option<&str>,
        tenant: Option<&str>,
    ) -> PyResult<Option<Filter>> {
        self.db
            .authorize_read(&self.name, operation, principal, tenant)
            .map_err(crate::collection_helpers::core_err)
    }

    /// An ids-only read (`what` names it in a refusal) through the read gate.
    /// Ids carry no payload a governance scope filter could narrow, so a
    /// scoped read fails closed (mirrors `search_ids`); a deny is an `Err`
    /// from [`Self::authorize`]. No observer ⇒ a single `Option` check.
    fn read_ids(&self, what: &str, read: impl FnOnce() -> Vec<u64>) -> PyResult<Vec<u64>> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, what)?;
        Ok(read())
    }
}

/// AND-composes a caller filter with an observer scope filter. The result
/// matches only rows satisfying both, so composing a scope can only narrow.
fn and_scope(caller: Option<Filter>, scope: Option<Filter>) -> Option<Filter> {
    match (caller, scope) {
        (None, None) => None,
        (Some(c), None) => Some(c),
        (None, Some(s)) => Some(s),
        (Some(c), Some(s)) => Some(Filter::new(Condition::And {
            conditions: vec![c.condition, s.condition],
        })),
    }
}

/// Post-filters search results in place, dropping any row failing the caller
/// filter or the observer scope filter (either may be absent). Each row is
/// tested as core tests a point — its id included, which a scope's `id`
/// reads, and a missing payload as `null` — so a scope such as `id != 2`
/// narrows here exactly as it does in core.
///
/// Exposed `pub(crate)` so leaf-only search paths that take no metadata filter
/// (sparse, parallel batch, graph embedding search) can apply an observer scope
/// filter as a post-filter (narrow-only) after the gate authorizes the read.
pub(crate) fn retain_by_filters(
    results: &mut Vec<SearchResult>,
    caller: Option<&Filter>,
    scope: Option<&Filter>,
) {
    if caller.is_none() && scope.is_none() {
        return;
    }
    results.retain(|r| {
        let (id, payload) = (r.point.id, r.point.payload.as_ref());
        caller.is_none_or(|f| f.matches_point(id, payload))
            && scope.is_none_or(|f| f.matches_point(id, payload))
    });
}

/// Refuses a read whose return shape cannot carry an observer scope filter
/// (ids/scores with no payload, or MATCH results with no filterable leaf).
/// Rather than silently returning unscoped rows, the read fails closed and the
/// caller is pointed at a filterable entry point. A `None` scope (plain allow)
/// is a no-op.
///
/// Exposed `pub(crate)` so the gate-at-binding-level read paths outside this
/// module (`PyGraphCollection` VelesQL methods) share the same fail-closed
/// contract.
pub(crate) fn deny_if_scoped(scope: Option<Filter>, context: &str) -> PyResult<()> {
    if scope.is_some() {
        return Err(pyo3::exceptions::PyPermissionError::new_err(format!(
            "{context} cannot honor the governance scope filter returned by the observer \
             (this entry point's result shape has no metadata-filtered leaf); \
             refusing to run unscoped. Use a filter-capable entry point such as \
             search()/search_request() or query() with the same predicate instead."
        )));
    }
    Ok(())
}

#[pymethods]
impl Collection {
    /// Get the collection name.
    #[getter]
    fn name(&self) -> &str {
        &self.name
    }

    /// Get collection configuration info.
    ///
    /// Returns:
    ///     Dict with name, dimension, metric, storage_mode, point_count,
    ///     metadata_only, and auto_reindex
    fn info(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        // info() returns the point count, a collection read the gate decides.
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "info")?;
        let config = self.inner.config();
        let dict = PyDict::new(py);
        dict.set_item(PyString::intern(py, "name"), config.name.as_str())?;
        dict.set_item(PyString::intern(py, "dimension"), config.dimension)?;
        dict.set_item(
            PyString::intern(py, "metric"),
            config.metric.canonical_name(),
        )?;
        dict.set_item(
            PyString::intern(py, "storage_mode"),
            config.storage_mode.canonical_name(),
        )?;
        dict.set_item(PyString::intern(py, "point_count"), self.size())?;
        dict.set_item(PyString::intern(py, "metadata_only"), config.metadata_only)?;
        let auto_reindex = config
            .auto_reindex_config
            .as_ref()
            .is_some_and(|c| c.enabled);
        dict.set_item(PyString::intern(py, "auto_reindex"), auto_reindex)?;
        Ok(dict.into_any().unbind())
    }

    /// Check if this is a metadata-only collection.
    fn is_metadata_only(&self) -> PyResult<bool> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "is_metadata_only")?;
        Ok(self.inner.is_metadata_only())
    }

    /// Check if the collection is empty.
    ///
    /// Emptiness derives from the point count — a collection read the gate
    /// decides like ``count``.
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope (fail closed).
    fn is_empty(&self) -> PyResult<bool> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "is_empty")?;
        Ok(self.any.is_empty())
    }

    /// Get the vector dimension of this collection.
    ///
    /// Returns:
    ///     int: The dimension (e.g. 768 for BERT embeddings)
    #[getter]
    fn dimension(&self) -> PyResult<usize> {
        // The dimension is part of the collection config `info()` gates.
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "dimension")?;
        Ok(self.inner.dimension())
    }

    /// Get the distance metric used by this collection.
    ///
    /// Returns:
    ///     str: The canonical metric name (e.g. "cosine", "euclidean", "dot")
    #[getter]
    fn metric(&self) -> PyResult<String> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "metric")?;
        Ok(self.inner.metric().canonical_name().to_owned())
    }

    /// Get the storage mode of this collection.
    ///
    /// Returns:
    ///     str: The canonical storage mode name (e.g. "full", "sq8", "binary",
    ///          "pq", "rabitq").
    #[getter]
    fn storage_mode(&self) -> PyResult<String> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "storage_mode")?;
        Ok(self.inner.storage_mode().canonical_name().to_owned())
    }

    /// Get the number of points in the collection; for the view of a graph
    /// collection, its every stored node, with an embedding or not.
    ///
    /// The count is a collection read, so the read gate decides it: a denial
    /// raises, and a scope — there are no rows to narrow — refuses the call
    /// rather than leak the unscoped count.
    ///
    /// Returns:
    ///     int: The point count
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope (fail closed).
    fn __len__(&self) -> PyResult<usize> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "__len__")?;
        Ok(self.size())
    }

    /// Get the number of points in the collection (a graph's every stored
    /// node), through the same read gate as ``__len__``.
    ///
    /// Returns:
    ///     int: The point count
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope (fail closed).
    fn count(&self) -> PyResult<usize> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "count")?;
        Ok(self.size())
    }

    /// Get all point IDs in the collection.
    ///
    /// Returns:
    ///     List[int]: All point IDs
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope filter (ids carry
    ///         no payload to filter — fail closed).
    fn all_ids(&self, py: Python<'_>) -> PyResult<Vec<u64>> {
        py.detach(|| self.read_ids("all_ids", || self.inner.all_ids()))
    }

    /// Full durability flush including vectors.idx serialization.
    ///
    /// Use on graceful shutdown to avoid a full WAL replay on next startup.
    /// For routine persistence, use ``flush()`` instead.
    fn flush_full(&self, py: Python<'_>) -> PyResult<()> {
        use crate::collection_helpers::core_err;
        py.detach(|| self.inner.flush_full().map_err(core_err))
    }

    /// Compact on-disk storage, reclaiming space left by deleted vectors.
    ///
    /// Returns:
    ///     int: Number of bytes reclaimed.
    fn compact_storage(&self, py: Python<'_>) -> PyResult<usize> {
        use crate::collection_helpers::core_err;
        py.detach(|| self.inner.compact_storage().map_err(core_err))
    }

    /// Rebuild (vacuum) the HNSW index, reclaiming space left by deleted or
    /// updated vectors. Same operation as the REST admin endpoint
    /// ``POST /collections/{name}/index/rebuild``.
    ///
    /// Returns:
    ///     int: Number of vectors the new index holds.
    fn rebuild_index(&self, py: Python<'_>) -> PyResult<usize> {
        use crate::collection_helpers::core_err;
        py.detach(|| self.inner.rebuild_index().map_err(core_err))
    }

    /// All point IDs in the collection — its rows, as ``all_ids`` lists them —
    /// ascending. Used by training paths that need every stored vector.
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope filter (ids carry
    ///         no payload to filter — fail closed).
    fn all_point_ids(&self, py: Python<'_>) -> PyResult<Vec<u64>> {
        py.detach(|| self.read_ids("all_point_ids", || self.inner.all_point_ids()))
    }

    /// Reorder the HNSW adjacency lists and vector storage for cache
    /// locality, so nodes traversed together during search sit close in
    /// memory. No-op for collections with fewer than 1000 vectors. Recall
    /// is preserved — only the physical layout changes.
    ///
    /// Best called after a bulk ``upsert`` on a freshly loaded collection,
    /// before serving queries.
    ///
    /// Returns:
    ///     None
    fn reorder_for_locality(&self, py: Python<'_>) -> PyResult<()> {
        use crate::collection_helpers::core_err;
        py.detach(|| self.inner.reorder_for_locality().map_err(core_err))
    }

    /// Apply post-creation overrides to advanced configuration fields and
    /// persist the updated ``config.json``.
    ///
    /// Three-state semantics per field: a key **absent** from ``config``
    /// leaves that field unchanged; a key present with value ``None``
    /// clears it; a key present with a value sets it.
    ///
    /// Args:
    ///     config: dict with optional keys ``pq_rescore_oversampling``
    ///         (int or None), ``deferred_indexing`` (dict with keys
    ///         ``enabled``, ``merge_threshold``, ``max_buffer_age_ms``, or
    ///         None), ``async_index_builder`` (dict with keys
    ///         ``merge_threshold``, ``segment_count``, or None).
    ///
    /// ``pq_rescore_oversampling`` takes effect at once, and so does a
    /// deferred indexer or an async index builder on a collection that runs
    /// none. Changing or disabling one the collection already runs takes
    /// effect at the next open: ``pending_reopen()`` names such settings.
    ///
    /// Returns:
    ///     None
    #[pyo3(signature = (config))]
    fn apply_advanced_config(&self, py: Python<'_>, config: &Bound<'_, PyDict>) -> PyResult<()> {
        use crate::collection_helpers::core_err;
        let pq = three_state(config, "pq_rescore_oversampling", |v| v.extract::<u32>())?;
        let deferred = three_state(config, "deferred_indexing", deferred_from_dict)?;
        let async_builder = three_state(config, "async_index_builder", async_builder_from_dict)?;
        py.detach(|| {
            self.inner
                .apply_advanced_config(pq, deferred, async_builder)
                .map_err(core_err)
        })
    }

    /// Streaming settings persisted by ``apply_advanced_config`` that are not
    /// in force yet and will be after the next open.
    ///
    /// Returns:
    ///     list[str]: config field names (``"deferred_indexing"``,
    ///     ``"async_index_builder"``); empty when every setting is live.
    fn pending_reopen(&self) -> PyResult<Vec<&'static str>> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "pending_reopen")?;
        Ok(self
            .inner
            .pending_reopen()
            .into_iter()
            .map(velesdb_core::collection::streaming::PendingReopen::field_name)
            .collect())
    }

    /// Get the current query guardrail limits for this collection.
    ///
    /// Returns:
    ///     dict with keys ``max_depth``, ``max_cardinality``,
    ///     ``memory_limit_bytes``, ``timeout_ms``, ``rate_limit_qps``,
    ///     ``circuit_failure_threshold``, ``circuit_recovery_seconds``.
    fn guard_rails(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "guard_rails")?;
        let limits = self.inner.guard_rails().limits();
        let dict = PyDict::new(py);
        dict.set_item("max_depth", limits.max_depth)?;
        dict.set_item("max_cardinality", limits.max_cardinality)?;
        dict.set_item("memory_limit_bytes", limits.memory_limit_bytes)?;
        dict.set_item("timeout_ms", limits.timeout_ms)?;
        dict.set_item("rate_limit_qps", limits.rate_limit_qps)?;
        dict.set_item(
            "circuit_failure_threshold",
            limits.circuit_failure_threshold,
        )?;
        dict.set_item("circuit_recovery_seconds", limits.circuit_recovery_seconds)?;
        Ok(dict.into())
    }

    /// Detach the auto-reindex manager attached to this collection, if any.
    ///
    /// Returns:
    ///     bool: True if a manager was detached, False if none was attached.
    fn detach_auto_reindex(&self) -> bool {
        self.inner.detach_auto_reindex().is_some()
    }

    /// Check whether the attached auto-reindex manager considers the index
    /// diverged from its optimal parameters.
    ///
    /// Read-only — does not mutate the manager or trigger a reindex.
    ///
    /// Returns:
    ///     dict with keys ``should_reindex``, ``current_m``, ``optimal_m``,
    ///     ``ratio`` (and ``reason`` when a reindex is recommended), or
    ///     ``None`` when no auto-reindex manager is attached.
    fn check_auto_reindex_divergence(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "check_auto_reindex_divergence")?;
        let Some(check) = self.inner.check_auto_reindex_divergence() else {
            return Ok(None);
        };
        let dict = PyDict::new(py);
        dict.set_item("should_reindex", check.should_reindex)?;
        dict.set_item("current_m", check.current_m)?;
        dict.set_item("optimal_m", check.optimal_m)?;
        dict.set_item("ratio", check.ratio)?;
        if let Some(reason) = &check.reason {
            dict.set_item("reason", format!("{reason:?}"))?;
        }
        Ok(Some(dict.into()))
    }

    /// Check if a secondary index exists on a payload field.
    ///
    /// Args:
    ///     field: The payload field name (e.g. "category")
    ///
    /// Returns:
    ///     bool: True if the index exists
    #[pyo3(signature = (field))]
    fn has_secondary_index(&self, field: &str) -> PyResult<bool> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "has_secondary_index")?;
        Ok(self.inner.has_secondary_index(field))
    }

    /// Drop a secondary index on a payload field.
    ///
    /// Args:
    ///     field: The payload field name
    ///
    /// Returns:
    ///     bool: True if the index existed and was dropped
    #[pyo3(signature = (field))]
    fn drop_secondary_index(&self, field: &str) -> bool {
        self.inner.drop_secondary_index(field)
    }

    /// Estimated heap bytes of every index ``list_indexes`` lists
    /// (secondary, graph property and range); the HNSW graph is not counted.
    ///
    /// Returns:
    ///     int: Memory usage in bytes
    fn indexes_memory_usage(&self) -> PyResult<usize> {
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "indexes_memory_usage")?;
        Ok(self.inner.indexes_memory_usage())
    }

    /// Analyze the collection and compute fresh statistics.
    ///
    /// Returns:
    ///     dict: Statistics including row_count, deleted_count, total_size_bytes,
    ///           column_stats, index_stats, etc.
    fn analyze(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        use crate::collection_helpers::core_err;
        // analyze() walks the column store for fresh statistics — the same
        // collection data explain() is gated for touching.
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "analyze")?;
        let stats = py.detach(|| self.inner.analyze().map_err(core_err))?;
        let json = serde_json::to_value(&stats).map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!("Stats serialization failed: {e}"))
        })?;
        crate::utils::json_to_python(py, &json)
    }

    /// Membership test: ``id in collection``.
    ///
    /// Args:
    ///     id: The point ID to look up
    ///
    /// Returns:
    ///     bool: True if a point with that ID exists in the collection
    ///
    /// Note: signature must omit ``py: Python<'_>`` so PyO3 installs this
    /// as the ``sq_contains`` slot. Otherwise Python falls back to
    /// ``__iter__`` and raises ``TypeError`` for the ``in`` operator.
    ///
    /// Raises:
    ///     PermissionError: If the read gate denies the read.
    ///     PermissionError: If the read gate returns a scope filter
    ///         (membership is id-only — fail closed rather than reveal the
    ///         existence of out-of-scope points).
    fn __contains__(&self, id: u64) -> PyResult<bool> {
        // Membership reveals point existence, so it is a gated read. The GIL
        // stays held (no `py` in the slot signature) — acceptable, since the
        // observer callback is Python code that needs it anyway.
        let scope = self.authorize(QueryOperationKind::Select, None, None)?;
        deny_if_scoped(scope, "__contains__")?;
        Ok(self
            .read_points(&[id])
            .map_err(crate::collection_helpers::core_err)?
            .into_iter()
            .next()
            .flatten()
            .is_some())
    }

    /// Graceful shutdown: full durability flush including ``vectors.idx``.
    ///
    /// Idempotent — safe to call multiple times. Equivalent to
    /// :py:meth:`flush_full` but named so collections can be used as a
    /// context manager (``with`` statement).
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        use crate::collection_helpers::core_err;
        py.detach(|| self.inner.flush_full().map_err(core_err))
    }

    /// Context manager entry — returns ``self`` so the collection can be
    /// bound by the ``as`` clause in a ``with`` statement.
    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Context manager exit — calls :py:meth:`close` and re-raises any
    /// exception raised inside the ``with`` block.
    #[pyo3(signature = (_exc_type=None, _exc_value=None, _traceback=None))]
    fn __exit__(
        &self,
        py: Python<'_>,
        _exc_type: Option<Py<PyAny>>,
        _exc_value: Option<Py<PyAny>>,
        _traceback: Option<Py<PyAny>>,
    ) -> PyResult<bool> {
        self.close(py)?;
        Ok(false)
    }
}
