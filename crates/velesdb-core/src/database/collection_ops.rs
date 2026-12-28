//! Collection CRUD dispatcher: create, delete, list, get, and diagnostics.
//!
//! Type-specific operations are in sibling modules:
//! - [`vector_ops`](super::vector_ops) — vector collection create/get
//! - [`graph_ops`](super::graph_ops) — graph collection create/get
//! - [`metadata_ops`](super::metadata_ops) — metadata-only collection create/get

use crate::collection::auto_reindex::AutoReindexManager;
use crate::collection::AnyCollection;
use crate::collection::Collection;
use crate::{CollectionType, DistanceMetric, Error, Result, StorageMode};

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

use super::name_locks::NameLock;
use super::open_dirs::DirClaim;
use super::registration::{Dropped, Reservation};
use super::Database;

impl Database {
    /// Reserves `name` for a create: validates it, locks it (the `names`
    /// field), and checks that it is free — in the registries and on disk
    /// — and that the database has room for one more collection.
    ///
    /// The name is validated against path traversal and forbidden
    /// characters **before** any filesystem operation. The error precedence
    /// is: invalid name, name taken, then the `LimitsConfig::max_collections`
    /// cap — callers that want to detect "too many collections" rely on the
    /// `GuardRail` variant.
    ///
    /// The reservation holds the name's lock until the create registered
    /// its collection, or failed: a second create of the name, a getter
    /// that would open what the create is writing, and a delete wait for
    /// it.
    ///
    /// # Errors
    ///
    /// `Error::InvalidCollectionName`; `Error::CollectionExists` when a
    /// registry holds the name or a collection is at its directory's path;
    /// `Error::CollectionUnopenable` when that directory holds a collection
    /// that could not be opened (`Database::taken_on_disk_error`), or is
    /// not the database's — no `config.json` (`Database::create_refusal`),
    /// or is what a delete could not remove yet, and still cannot be
    /// (`dir_moves::remove_deleted`); `Error::GuardRail` at the cap.
    pub(super) fn reserve_collection_name<'a>(&'a self, name: &'a str) -> Result<Reservation<'a>> {
        crate::validation::validate_collection_name(name)?;
        let lock = self.names.lock(name);

        if self.collection_exists_in_registry(name) {
            return Err(Error::CollectionExists(name.to_string()));
        }

        let collection_path = self.collection_dir(name)?;
        remove_if_deleted(name, &collection_path)?;
        if crate::storage::presence::is_there(&collection_path)? {
            return Err(self.create_refusal(name, &collection_path));
        }

        let reserved = self.count_under_the_cap(lock)?;
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::NameFree);
        Ok(reserved)
    }

    /// Counts the create that holds `lock` against
    /// `LimitsConfig::max_collections`.
    ///
    /// The limit is tenant-wide, not per type: every typed registry counts,
    /// and so does every create that passed here and has not registered
    /// its collection yet (the `creating` field). The count and the
    /// increment are one step under `creating`, and a create moves its
    /// place from `creating` to its registry under the same lock
    /// (`Reservation::register`): creates that run together cannot take
    /// the same last place, and none is counted twice.
    fn count_under_the_cap<'a>(&'a self, lock: NameLock<'a>) -> Result<Reservation<'a>> {
        let mut creating = self.creating.lock();
        let total_collections = self.vector_colls.read().len()
            + self.graph_colls.read().len()
            + self.metadata_colls.read().len()
            + *creating;
        let cap = self.config.limits.max_collections;
        if total_collections >= cap {
            return Err(Error::GuardRail {
                kind: crate::error::GuardRailKind::Capacity,
                message: format!(
                    "max_collections limit reached ({total_collections} / {cap}); \
                 raise `limits.max_collections` in VelesConfig to create more"
                ),
            });
        }
        *creating += 1;
        drop(creating);
        Ok(Reservation::counted(self, lock))
    }

    /// Pushes the live [`LimitsConfig`](crate::config::LimitsConfig) ingest/
    /// search caps into a collection (parity item E).
    ///
    /// Single helper reused by the vector / graph / metadata registration and
    /// disk-open paths so all three thread the same runtime limits into the
    /// `Collection`. The limits are **not** persisted to `config.json`: they
    /// are re-pushed on every open from the live `VelesConfig`.
    fn push_runtime_limits(&self, coll: &crate::collection::Collection) {
        coll.set_runtime_limits(crate::collection::RuntimeLimits::from_config(
            &self.config.limits,
        ));
        // `[search]` alongside `[limits]`, same contract: resolved here because
        // `Database` is the only component holding a `VelesConfig`, pushed on
        // every open, never persisted (#2087 quality, #2591 result ceiling).
        coll.set_runtime_search_quality(self.config.search.resolved_quality());
        coll.set_runtime_max_results(self.config.search.max_results);
    }

    /// Admits a collection into a typed registry: pushes the live runtime
    /// limits and guard-rails into it, wires its writes to the observer, then
    /// runs `insert`.
    ///
    /// The single path every create, startup-load and disk-open registration
    /// goes through, so no collection reaches a registry without the limits
    /// of [`Database::update_guardrails`], and no write to a registered
    /// collection escapes `DatabaseObserver::on_upsert`, whatever surface
    /// makes it. `insert` runs under the `guardrail_limits` read lock — see
    /// that field for why the lock spans the insert.
    pub(super) fn admit_collection(
        &self,
        name: &str,
        coll: &crate::collection::Collection,
        insert: impl FnOnce(),
    ) {
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Registering);
        self.push_runtime_limits(coll);
        if let Some(observer) = &self.observer {
            coll.attach_upsert_observer(name, std::sync::Arc::clone(observer));
        }
        let limits = self.guardrail_limits.read();
        coll.guard_rails().update_limits(&limits);
        insert();
        drop(limits);
    }

    /// The disk fallback of a `get_*_collection` whose registry held no such
    /// name: runs `open` — which opens the collection and admits it into
    /// its registry — unless a registry holds the name, holding the name's
    /// lock across the look and the open (the `names` field).
    ///
    /// Without the lock, two getters of one name would both find it in no
    /// registry and both open its directory: two handles over one set of
    /// files. So would a getter and the create that is writing the
    /// collection, or the delete that is removing it.
    ///
    /// The directory is claimed for the name before it is opened (the
    /// `open_dirs` field). One that another name holds — a link to it, or
    /// another spelling of its name on a file system that folds case — is
    /// not opened a second time: the getter answers `None`, and says why
    /// in the log, once for the name and its holder.
    pub(super) fn open_once<C>(
        &self,
        name: &str,
        registered: impl Fn() -> Option<C>,
        open: impl FnOnce() -> Option<C>,
    ) -> Option<C> {
        let path = self.collection_dir(name).ok()?;
        let _opening = self.names.lock(name);
        if let Some(found) = registered() {
            return Some(found);
        }
        if self.collection_exists_in_registry(name) {
            // Registered as another kind: nothing of this kind to open.
            return None;
        }
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Claiming);
        let claim = self.claim_or_log(name, &path)?;
        let opened = open()?;
        claim.keep();
        Some(opened)
    }

    /// The directory `path` claimed for a getter of `name`. `None` when
    /// nothing is there, or, said in the log, when another name holds it or
    /// it cannot be looked at.
    fn claim_or_log(&self, name: &str, path: &std::path::Path) -> Option<DirClaim<'_>> {
        match self.open_dirs.claim(name, path) {
            Ok(Ok(claim)) => return Some(claim),
            Ok(Err(holder)) => self.log_refusal(name, &holder, || {
                format!("its directory is open as collection '{holder}'")
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => self.log_refusal(name, &error.to_string(), || {
                format!("its directory cannot be looked at: {error}")
            }),
        }
        None
    }

    /// Logs that `name` was not opened: `holder` has its directory open, or
    /// is the error of the look at it. Once for a name and what refused it:
    /// a getter asked again and again — `get_any_collection` alone asks
    /// each kind — does not fill the log.
    fn log_refusal(&self, name: &str, holder: &str, why: impl FnOnce() -> String) {
        if self.open_dirs.refusal_is_news(name, holder) {
            #[cfg(test)]
            super::open_hooks::count(super::open_hooks::Counted::RefusalsLogged);
            tracing::warn!(collection = name, "not opened: {}", why());
        }
    }

    /// A handle on every registered collection, with its name: vector,
    /// graph, then metadata collections.
    ///
    /// Whatever is done with a collection is done on a handle, with no
    /// registry guard held: a flush, a write or a delete can wait at the
    /// collection's directory gate (`index/dir_life.rs`), and a guard held
    /// meanwhile would keep out the delete that has to unregister it, or the
    /// create queued on the registry, and behind that one every getter. A
    /// collection may be deleted while the caller goes through the handles:
    /// what writes through one then answers
    /// [`Error::CollectionDropped`].
    pub(super) fn handles(&self) -> Vec<(String, Collection)> {
        let mut handles = handles_of(&self.vector_colls, |c| c.inner.clone());
        handles.extend(handles_of(&self.graph_colls, |c| c.inner.clone()));
        handles.extend(handles_of(&self.metadata_colls, |c| c.inner.clone()));
        handles
    }

    /// A handle on the registered collection `name`, whatever its kind, as
    /// [`Self::handles`] gives them.
    fn handle(&self, name: &str) -> Option<Collection> {
        handle_of(&self.vector_colls, name, |c| c.inner.clone())
            .or_else(|| handle_of(&self.graph_colls, name, |c| c.inner.clone()))
            .or_else(|| handle_of(&self.metadata_colls, name, |c| c.inner.clone()))
    }

    /// Checks whether a collection name exists in any of the typed registries.
    pub(super) fn collection_exists_in_registry(&self, name: &str) -> bool {
        self.vector_colls.read().contains_key(name)
            || self.graph_colls.read().contains_key(name)
            || self.metadata_colls.read().contains_key(name)
    }

    /// Enforces `LimitsConfig::max_dimensions` on a prospective vector
    /// collection creation.
    ///
    /// Complements [`crate::validation::validate_dimension`] (the static
    /// `65_536` hard ceiling): the config-driven limit is typically tighter
    /// — 4096 by default — and is consulted here so the guard-rail can
    /// be relaxed per tenant via [`Database::open_with_config`] without
    /// touching the static constant.
    ///
    /// Dimension `0` is accepted because it is the sentinel used by
    /// metadata-only and graph-without-embeddings collections. Callers
    /// that need to reject zero should do so upstream via
    /// [`crate::validation::validate_dimension`].
    pub(super) fn enforce_vector_dimension_limit(&self, dimension: usize) -> Result<()> {
        if dimension == 0 {
            return Ok(());
        }
        let cap = self.config.limits.max_dimensions;
        if dimension > cap {
            return Err(Error::GuardRail {
                kind: crate::error::GuardRailKind::Capacity,
                message: format!(
                    "vector dimension {dimension} exceeds configured max_dimensions cap of {cap}; \
                 raise `limits.max_dimensions` in VelesConfig to allow larger vectors"
                ),
            });
        }
        Ok(())
    }

    /// Creates a new collection with the specified parameters.
    ///
    /// # Arguments
    ///
    /// * `name` - Unique name for the collection
    /// * `dimension` - Vector dimension (e.g., 768 for many embedding models)
    /// * `metric` - Distance metric to use for similarity calculations
    ///
    /// # Errors
    ///
    /// - Returns `Error::CollectionExists` if a collection with the same name already exists.
    /// - Returns an error if the directory cannot be created or storage initialization fails.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use velesdb_core::{Database, DistanceMetric};
    /// let db = Database::open("./data")?;
    /// db.create_collection("documents", 768, DistanceMetric::Cosine)?;
    /// # Ok::<(), velesdb_core::Error>(())
    /// ```
    ///
    /// Returns [`Error::CollectionUnopenable`]
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_collection(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
    ) -> Result<()> {
        self.create_collection_with_options(name, dimension, metric, StorageMode::default())
    }

    /// Creates a new collection with custom storage options.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`]
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_collection_with_options(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
    ) -> Result<()> {
        self.create_vector_collection_with_options(name, dimension, metric, storage_mode)
    }

    /// Returns a type-erased collection handle by name.
    ///
    /// Checks vector → graph → metadata registries in order.
    /// Returns `None` if no collection with the given name exists.
    #[must_use]
    pub fn get_any_collection(&self, name: &str) -> Option<AnyCollection> {
        if let Some(c) = self.get_vector_collection(name) {
            return Some(AnyCollection::Vector(c));
        }
        if let Some(c) = self.get_graph_collection(name) {
            return Some(AnyCollection::Graph(c));
        }
        if let Some(c) = self.get_metadata_collection(name) {
            return Some(AnyCollection::Metadata(c));
        }
        None
    }

    /// Any collection as a [`VectorCollection`](crate::VectorCollection) view: a vector collection as
    /// is, a graph or metadata collection through its structural
    /// `into_vector_view`. Gated reads resolve through it, so a graph
    /// collection's node embeddings answer a dense search, and a metadata
    /// collection refuses one on its dimension — never "not found" for a
    /// collection that exists.
    #[must_use]
    pub fn get_collection_view(&self, name: &str) -> Option<crate::VectorCollection> {
        Some(match self.get_any_collection(name)? {
            AnyCollection::Vector(c) => c,
            AnyCollection::Graph(g) => g.into_vector_view(),
            AnyCollection::Metadata(m) => m.into_vector_view(),
        })
    }

    /// Returns the write generation for a named collection, if it exists.
    #[must_use]
    pub fn collection_write_generation(&self, name: &str) -> Option<u64> {
        self.handle(name).map(|c| c.write_generation())
    }

    /// Returns the index generation of a named collection, if it exists: how
    /// many times its index set — the secondary indexes a plan reads, the
    /// graph property and range indexes — changed since it was opened.
    /// Threaded into the compiled plan cache key beside
    /// [`Self::collection_write_generation`].
    #[must_use]
    pub(crate) fn collection_index_generation(&self, name: &str) -> Option<u64> {
        self.handle(name).map(|c| c.index_generation())
    }

    /// Returns the set of payload field names covered by a secondary index
    /// for the named collection (issue #607). Empty set when the collection
    /// has no indexes or does not exist.
    ///
    /// Used by `Database::build_plan_with_stats` to thread the real
    /// indexed-field set into `QueryPlan::from_query_with_stats` so that
    /// `IndexLookup` plan nodes are generated in the EXPLAIN tree when a
    /// WHERE clause targets an indexed column.
    #[must_use]
    pub fn indexed_fields_for(&self, name: &str) -> std::collections::HashSet<String> {
        self.handle(name)
            .map(|c| c.indexed_field_names())
            .unwrap_or_default()
    }

    /// Returns the live graph `CollectionStats` (node/edge counts, average
    /// degree, label selectivity) for the named collection, used by the
    /// `MatchQueryPlanner` to choose a traversal strategy in EXPLAIN of a
    /// MATCH query (backlog #14). `None` when the collection does not exist.
    #[must_use]
    pub(crate) fn match_stats_for(
        &self,
        name: &str,
    ) -> Option<crate::velesql::match_planner::MatchGraphStats> {
        self.handle(name)
            .map(|c| c.compute_match_collection_stats())
    }

    /// Returns the analyze generation for a named collection, if it exists
    /// (issue #608).
    ///
    /// Parallel to [`Self::collection_write_generation`], but tracks `ANALYZE`
    /// invocations instead of data mutations. Threaded into the compiled plan
    /// cache key so that an `ANALYZE` run alone invalidates cached plans whose
    /// cost estimates pre-date the fresh calibrated statistics.
    #[must_use]
    pub fn collection_analyze_generation(&self, name: &str) -> Option<u64> {
        self.handle(name).map(|c| c.analyze_generation())
    }

    /// Renders every graph collection's metrics as a Prometheus exposition.
    ///
    /// One `GraphMetrics` exists per edge store, so the samples are tagged
    /// with the collection they came from and each family is declared once;
    /// see `collection::graph::graph_metrics_to_prometheus`. Returns an empty
    /// string when the database holds no graph collection.
    #[must_use]
    pub fn graph_metrics_prometheus(&self) -> String {
        let mut graphs = handles_of(&self.graph_colls, Clone::clone);
        // Stable output: a scrape diff should reflect metric movement, not
        // HashMap iteration order.
        graphs.sort_by(|(a, _), (b, _)| a.cmp(b));
        let metrics: Vec<_> = graphs
            .iter()
            .map(|(name, coll)| (name.as_str(), coll.metrics()))
            .collect();
        crate::collection::graph::graph_metrics_to_prometheus(&metrics)
    }

    /// Sets the two storage gauges of `metrics` from the live registries, so
    /// a scrape reads the database as it is (EPIC-050):
    ///
    /// - `velesdb_documents_total` — points across every vector, graph and
    ///   metadata collection;
    /// - `velesdb_index_size_bytes` — the summed `indexes_memory_usage()` of
    ///   every collection (see
    ///   [`VectorCollection::indexes_memory_usage`](crate::VectorCollection::indexes_memory_usage)):
    ///   the estimated heap of its secondary, property and range indexes. The
    ///   HNSW graph and the BM25 index carry no size accounting and are not
    ///   counted.
    ///
    /// Gauges rather than counters, recomputed per call: `/metrics` calls
    /// this before every export.
    ///
    /// The registries are read only to clone the collection handles: the
    /// walk of every index runs with no registry lock held, so a scrape that
    /// waits on an index being backfilled cannot hold a registry reader that
    /// a collection create or delete — and every request queued behind that
    /// writer — would then wait on.
    pub fn refresh_storage_gauges(&self, metrics: &crate::metrics::OperationalMetrics) {
        let mut points = 0usize;
        let mut index_bytes = 0usize;
        for (_, coll) in self.handles() {
            points += coll.len();
            index_bytes += coll.indexes_memory_usage();
        }
        metrics.set_documents(u64::try_from(points).unwrap_or(u64::MAX));
        metrics.set_index_size(u64::try_from(index_bytes).unwrap_or(u64::MAX));
    }

    /// Renders the process-wide MATCH query metrics as a Prometheus
    /// exposition (EPIC-050 US-002).
    ///
    /// Unlike graph metrics, MATCH metrics are not tagged per collection:
    /// `MATCH` queries currently record into one global collector regardless
    /// of which collection they touch (`match_metrics::global_match_metrics`).
    #[must_use]
    pub fn match_metrics_prometheus(&self) -> String {
        crate::collection::search::query::match_metrics::global_match_metrics().to_prometheus()
    }

    /// Lists all collection names in the database.
    ///
    /// Includes collections created via any typed API (vector, graph, metadata).
    pub fn list_collections(&self) -> Vec<String> {
        let vector_colls = self.vector_colls.read();
        let graph_colls = self.graph_colls.read();
        let metadata_colls = self.metadata_colls.read();

        let mut names: std::collections::HashSet<String> = vector_colls.keys().cloned().collect();
        for k in graph_colls.keys() {
            names.insert(k.clone());
        }
        for k in metadata_colls.keys() {
            names.insert(k.clone());
        }
        // Every key is cloned, so the three maps are read as one consistent
        // snapshot and then released together before the sort below.
        drop(metadata_colls);
        drop(graph_colls);
        drop(vector_colls);
        let mut result: Vec<String> = names.into_iter().collect();
        result.sort();
        result
    }

    /// Deletes a collection by name: its directory, with everything in it,
    /// and its registry entries.
    ///
    /// A collection directory that is a link — to another disk — is deleted
    /// too: the directory the link leads to, then the link.
    ///
    /// # A collection that cannot be opened
    ///
    /// A collection on disk whose open failed is in no registry, and is
    /// still dropped by this call: its directory is moved aside whole, to
    /// `<name>.unreadable-<unix milliseconds>` beside it, nothing in it is
    /// removed, and the name is free again. The call succeeds, and so does
    /// `DROP COLLECTION`, with or without `IF EXISTS`. Before that, the
    /// directory is opened once more: one repaired by hand since is a
    /// collection like any other, and is deleted.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidCollectionName`] if the name is invalid.
    /// - [`Error::CollectionNotFound`] if no registry holds the name and no
    ///   open of its directory failed. A directory copied in while the
    ///   database runs, which no getter has asked for yet, is not found.
    /// - [`Error::CollectionUnopenable`] if the collection cannot be opened
    ///   and its directory is a link: nothing is moved or removed, and the
    ///   message says why the open failed. The same error if the name's
    ///   directory is no collection — no `config.json`:
    ///   it is left as it is, and the message names it.
    /// - [`Error::Io`] if neither the collection's directory nor its
    ///   `config.json` can be renamed: the delete changed nothing, and the
    ///   collection is as it was, in the registry and on disk; or if the
    ///   directory of a collection that cannot be opened cannot be moved to
    ///   its quarantine name.
    ///
    /// # A collection another handle keeps open
    ///
    /// It is deleted too, and the handle takes no write any more
    /// ([`Error::CollectionDropped`]). Windows can keep a file the handle
    /// has open or mapped: it stays under the collection's name, which holds
    /// no collection, until a create of the name or the next open removes
    /// it, and the create is refused ([`Error::CollectionUnopenable`])
    /// while the file is kept.
    pub fn delete_collection(&self, name: &str) -> Result<()> {
        crate::validation::validate_collection_name(name)?;
        let callback = self.remove_collection(name)?;

        if let Some(ref obs) = self.observer {
            obs.on_collection_deleted(name);
        }

        self.schema_version
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // The caller's code, last: the name is free, and nothing is held.
        drop(callback);

        Ok(())
    }

    /// Removes a collection's directory and its registry entries, under
    /// its name's lock (the `names` field): a create or a lazy open of the
    /// name in progress finishes first, and the delete then finds the
    /// collection it registered. The lock is held until the directory is
    /// gone, the registries no longer hold the name and the directory's
    /// claim is given back: a create that waited finds the name free.
    ///
    /// The delete is whole (`dir_moves`): it is committed in one step —
    /// the directory renamed aside, or its `config.json` where that is
    /// refused — under the directory's gate held alone: the writes in
    /// progress through a handle on it end first, and the ones that come
    /// wait. The collection stays open and registered until then, so a
    /// delete that is refused has changed nothing: the writes that waited
    /// run, and nothing was closed, unregistered or purged. One that is
    /// committed ends the directory's life (`wal_appender::forget_dir_after`):
    /// every handle kept on it is refused from then on. The collection's
    /// stream is then stopped, which gives back the handle its task holds,
    /// and the registered handle dropped, which closes its files unless another keeps
    /// them open, and what is left of the directory removed; what cannot be
    /// is logged, and removed by the next open or create of the name.
    ///
    /// A name no registry holds is settled by
    /// `Database::drop_unregistered`: not found, or a collection that
    /// cannot be opened, whose directory is moved aside. A getter that no
    /// longer finds the name registered waits for its lock, and answers by
    /// how the delete ended.
    ///
    /// Returns the collection's auto-reindex manager, which holds the
    /// caller's callback, for the caller to drop once the name's lock is
    /// released.
    fn remove_collection(&self, name: &str) -> Result<Option<Arc<AutoReindexManager>>> {
        let _deleting = self.names.lock(name);
        if !self.collection_exists_in_registry(name)
            && self.drop_unregistered(name)? == Dropped::MovedAside
        {
            return Ok(None);
        }
        let collection_path = self.collection_dir(name)?;
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Deleting);
        let deleted = crate::index::wal_appender::forget_dir_after(
            &collection_path,
            Some(&self.open),
            || super::dir_moves::commit_delete(&collection_path),
        )
        .map_err(|error| error.of_collection(name))?;
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Unregistering);
        let closed = self.remove_from_all_registries(name);
        let callback = closed.as_ref().and_then(Collection::auto_reindex_manager);
        closed.iter().for_each(Collection::stop_streaming);
        drop(closed);
        self.open_dirs.release(name);
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::LettingGo);
        if let Some(deleted) = deleted {
            super::dir_moves::let_go(&deleted);
        }
        Ok(callback)
    }

    /// Removes a collection from all registries and caches; returns the
    /// registered handle, to be dropped with no registry locked.
    fn remove_from_all_registries(&self, name: &str) -> Option<Collection> {
        let vector = taken(&self.vector_colls, name).map(|c| c.inner);
        let graph = taken(&self.graph_colls, name).map(|c| c.inner);
        let metadata = taken(&self.metadata_colls, name).map(|c| c.inner);
        taken(&self.collection_stats, name);
        taken(&self.join_store_cache, name);
        vector.or(graph).or(metadata)
    }

    /// Creates a new collection with a specific type (Vector, Graph, or `MetadataOnly`).
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`]
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_collection_typed(
        &self,
        name: &str,
        collection_type: &CollectionType,
    ) -> Result<()> {
        match collection_type {
            CollectionType::Vector {
                dimension,
                metric,
                storage_mode,
            } => {
                self.create_vector_collection_with_options(name, *dimension, *metric, *storage_mode)
            }
            CollectionType::MetadataOnly => self.create_metadata_collection(name),
            CollectionType::Graph {
                dimension,
                metric,
                schema,
            } => self.create_graph_collection_from_type(name, *dimension, *metric, schema),
        }
    }

    /// Returns the live query guard-rails: the last value
    /// [`Self::update_guardrails`] applied, or `QueryLimits::default()`.
    #[must_use]
    pub fn guardrail_limits(&self) -> crate::guardrails::QueryLimits {
        self.guardrail_limits.read().clone()
    }

    /// Replaces the query guard-rails of the whole database (full replacement).
    ///
    /// Every field reaches every collection — the registered ones now, and
    /// every one created or opened afterwards, which starts from this value:
    /// the per-query snapshot (`max_depth`, `max_cardinality`,
    /// `memory_limit_bytes`, `timeout_ms`), the rate limiter
    /// (`rate_limit_qps`) and the circuit breaker
    /// (`circuit_failure_threshold`, `circuit_recovery_seconds`). Token
    /// buckets and breaker state survive the update (see
    /// [`GuardRails::update_limits`](crate::guardrails::GuardRails::update_limits)).
    /// Not persisted: a reopened database starts from the defaults.
    ///
    /// Applies `limits` unchecked, as it always has. Prefer
    /// [`Self::update_guardrails_with`], which refuses limits that fail
    /// [`QueryLimits::validate`](crate::guardrails::QueryLimits::validate) —
    /// `PUT /guardrails` and the Python, Mobile and Tauri bindings go through
    /// it.
    #[expect(clippy::significant_drop_tightening)] // Reason: the write guard must span the propagation, or a collection registered in between would start from the old limits
    pub fn update_guardrails(&self, limits: &crate::guardrails::QueryLimits) {
        let mut live = self.guardrail_limits.write();
        live.clone_from(limits);
        self.propagate_guardrails(&live);
    }

    /// Edits the live query guard-rails and propagates the result as one
    /// atomic step; returns the limits now in force.
    ///
    /// The partial-update form of [`Self::update_guardrails`] (`PUT
    /// /guardrails` changes only the fields its body names): two concurrent
    /// edits of different fields both land, where a read-then-replace pair
    /// would lose one. `edit` runs on a copy, which must pass
    /// [`QueryLimits::validate`](crate::guardrails::QueryLimits::validate)
    /// before anything changes. It runs under the guard-rail lock, so it must
    /// not call back into this database (`parking_lot` locks are not
    /// reentrant).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] if the edited limits fail validation; the
    /// live limits are then unchanged.
    pub fn update_guardrails_with(
        &self,
        edit: impl FnOnce(&mut crate::guardrails::QueryLimits),
    ) -> Result<crate::guardrails::QueryLimits> {
        let mut live = self.guardrail_limits.write();
        let mut next = live.clone();
        edit(&mut next);
        next.validate()?;
        *live = next;
        self.propagate_guardrails(&live);
        Ok(live.clone())
    }

    /// Pushes `limits` to every registered collection. Called with the
    /// guard-rail write lock held, so a collection registered concurrently
    /// (`admit_collection`, which reads that lock) either is visited here or
    /// starts from `limits`.
    fn propagate_guardrails(&self, limits: &crate::guardrails::QueryLimits) {
        for (_, coll) in self.handles() {
            coll.guard_rails().update_limits(limits);
        }
    }

    /// Returns diagnostics for a named collection.
    ///
    /// Diagnostics carry the point count and index health — a collection read
    /// the gate decides in-core so every surface inherits it: a denial
    /// refuses it and a scope, with no rows to narrow, refuses it too
    /// (`VELES-009`).
    ///
    /// # Errors
    ///
    /// Returns `Error::CollectionNotFound` if the collection does not exist,
    /// or the read gate's refusal.
    pub fn collection_diagnostics(
        &self,
        name: &str,
    ) -> Result<crate::collection::CollectionDiagnostics> {
        self.require_unscoped(
            name,
            crate::observer::QueryOperationKind::Select,
            "collection diagnostics",
            &super::read_authorization::GateDecisions::default(),
        )?;
        if let Some(c) = self.get_vector_collection(name) {
            return Ok(c.diagnostics());
        }
        if let Some(c) = self.get_graph_collection(name) {
            return Ok(c.diagnostics());
        }
        if let Some(c) = self.get_metadata_collection(name) {
            return Ok(c.diagnostics());
        }
        Err(self.missing_collection(name))
    }
}

/// Removes the directory `dir` of `name` when it is what a delete left of a
/// collection (`dir_moves::remove_deleted`), for a create.
///
/// # Errors
///
/// `Error::CollectionUnopenable` when it cannot be removed; the I/O error of
/// a path that cannot be looked at.
fn remove_if_deleted(name: &str, dir: &std::path::Path) -> Result<()> {
    if super::dir_moves::is_deleted(dir)? {
        super::dir_moves::remove_deleted(dir)
            .map_err(|error| Error::create_over_deleted(name, dir, &error))?;
    }
    Ok(())
}

/// `handle` of every collection of one `registry`, whose guard is released
/// before this returns.
fn handles_of<C, H>(
    registry: &RwLock<HashMap<String, C>>,
    handle: impl Fn(&C) -> H,
) -> Vec<(String, H)> {
    let registry = registry.read();
    let named = |(name, coll): (&String, &C)| (name.clone(), handle(coll));
    registry.iter().map(named).collect()
}

/// Takes the entry `name` out of one `registry`, whose guard is released
/// before this returns.
fn taken<C>(registry: &RwLock<HashMap<String, C>>, name: &str) -> Option<C> {
    registry.write().remove(name)
}

/// `handle` of the collection `name` of one `registry`, as [`handles_of`].
fn handle_of<C, H>(
    registry: &RwLock<HashMap<String, C>>,
    name: &str,
    handle: impl Fn(&C) -> H,
) -> Option<H> {
    registry.read().get(name).map(handle)
}
