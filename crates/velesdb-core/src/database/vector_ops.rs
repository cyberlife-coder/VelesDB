//! Vector collection creation and retrieval operations.

use crate::collection::{Collection, CollectionConfig, VectorCollection};
use crate::index::hnsw::{HnswOverrides, HnswParams};
use crate::{CollectionType, DistanceMetric, Result, StorageMode};

use super::{Database, VectorSettings};

impl Database {
    /// Resolves the HNSW parameters for a collection about to be created.
    ///
    /// Implements the `[hnsw]` half of the configuration precedence chain
    /// (issue #2087). From strongest to weakest:
    ///
    /// 1. **Per-collection creation argument** — the `m` / `ef_construction`
    ///    passed to the constructor, or a whole `HnswParams` handed to
    ///    [`Database::create_vector_collection_with_params`], which does not
    ///    consult the config at all.
    /// 2. **`VelesConfig`'s `[hnsw]` section** — the deployment-wide default.
    /// 3. **Built-in engine default** — `HnswParams::auto(dimension)`.
    ///
    /// Per-query `WITH (...)` overrides sit above all three but never reach
    /// here: they tune `ef_search` at query time, whereas everything resolved
    /// in this function is graph *topology*, fixed when the index is built.
    ///
    /// Because the resolved params are persisted in the collection's
    /// `config.json`, a collection keeps the topology it was created with:
    /// editing `[hnsw]` later changes new collections only. Applying it to an
    /// existing one is a full index rebuild, which is `auto_reindex`'s job,
    /// not a config reload's.
    ///
    /// Resolution is layered here, in the only component that owns a
    /// `VelesConfig`, so a direct `VectorCollection::create` caller is
    /// unaffected by any file on disk: it receives a `HnswParams` value that
    /// is already an answer.
    ///
    /// That is a claim about *decisions*, not about imports.
    /// [`HnswParams::from_config`](crate::index::hnsw::HnswParams::from_config)
    /// names `config::HnswConfig` in its signature, exactly as
    /// `RuntimeLimits::from_config` names `LimitsConfig` — one pure mapping
    /// function per table, sitting beside the type it produces. What neither
    /// module does is *read* configuration: nothing below this function
    /// consults a `VelesConfig`, and the precedence chain exists only here.
    ///
    /// `storage_mode` is left at whatever `HnswParams::auto` produced: every
    /// constructor downstream overwrites it with the collection's own storage
    /// mode argument.
    ///
    /// Returns `None` when **no** level chose anything — neither argument, and
    /// an untouched `[hnsw]` section. That is not the same as returning
    /// `HnswParams::auto(dimension)`: a collection persists this value, and
    /// `hnsw_params: None` on disk means "nobody ever chose", exactly as
    /// `pq_rescore_oversampling: None` does a field away. Materializing a
    /// snapshot of today's auto-tuned defaults into that slot would build the
    /// identical index and destroy the distinction a later migration reads.
    /// Callers that need a concrete value regardless say so at the call site
    /// with `unwrap_or_else(|| HnswParams::auto(dimension))`.
    pub(super) fn resolve_hnsw_params(
        &self,
        dimension: usize,
        m: Option<usize>,
        ef_construction: Option<usize>,
    ) -> Option<HnswParams> {
        if m.is_none()
            && ef_construction.is_none()
            && self.config.hnsw.m.is_none()
            && self.config.hnsw.ef_construction.is_none()
        {
            return None;
        }

        // Level 2 first, then level 1 on top of it, so a per-field argument
        // overrides only the field it names.
        let pinned = HnswOverrides {
            m,
            ef_construction,
            ..HnswOverrides::default()
        };
        Some(pinned.apply_to(HnswParams::from_config(dimension, &self.config.hnsw)))
    }

    /// Creates a new vector collection.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_vector_collection(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
    ) -> Result<()> {
        self.create_vector_collection_with_options(name, dimension, metric, StorageMode::default())
    }

    /// Creates a new vector collection with custom storage options.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists
    /// or if the dimension exceeds the configured `max_dimensions` limit.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_vector_collection_with_options(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
    ) -> Result<()> {
        // #2087: no per-collection HNSW argument here, so the `[hnsw]` section
        // is the strongest level that applies; `None` is stored when it is
        // untouched.
        self.create_vector(name, dimension, metric, storage_mode, |config| {
            config.hnsw_params = self.resolve_hnsw_params(dimension, None, None);
        })
    }

    /// Creates a new vector collection with custom HNSW parameters.
    ///
    /// When `m` or `ef_construction` are `Some`, those values win over the
    /// configured `[hnsw]` section, which in turn wins over the
    /// dimension-based auto-tuned defaults from [`HnswParams::auto`] — see
    /// `Database::resolve_hnsw_params` for the full chain. The two arguments
    /// are resolved independently, so pinning one still takes the other from
    /// config.
    ///
    /// Shortcut for [`Database::create_vector_collection_with_params`] that
    /// only overrides `max_connections` and `ef_construction`.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    pub fn create_vector_collection_with_hnsw(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        m: Option<usize>,
        ef_construction: Option<usize>,
    ) -> Result<()> {
        // #2087: each argument is resolved on its own — a caller that pins
        // only `m` still picks up `ef_construction` from `[hnsw]`.
        //
        // Materialized unconditionally, unlike the path above: this
        // constructor already persisted `Some(HnswParams::auto(dimension))`
        // before the wiring, so keeping `None` here would be the behaviour
        // change rather than avoiding one.
        let params = self
            .resolve_hnsw_params(dimension, m, ef_construction)
            .unwrap_or_else(|| HnswParams::auto(dimension));
        self.create_vector_collection_with_params(
            name,
            dimension,
            metric,
            storage_mode,
            params,
            None,
        )
    }

    /// Creates a new vector collection with the HNSW parameters the caller
    /// pins, core resolving every unpinned one.
    ///
    /// Each field of `overrides` left `None` is resolved as
    /// [`Self::create_vector_collection_with_hnsw`] resolves `m` and
    /// `ef_construction` (#2087): from the `[hnsw]` section, then from the
    /// auto-tuning for `dimension`. This is the constructor for a surface that
    /// takes optional tuning fields (REST, Python, Tauri): none of them merges
    /// over a base of its own any more.
    ///
    /// With nothing pinned and no `pq_rescore_oversampling`, it is
    /// [`Self::create_vector_collection_with_options`], which persists "nobody
    /// chose" rather than a snapshot of today's defaults.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::Config`] for an out-of-range parameter
    /// (e.g. `alpha < 1.0`) before anything is created, or any error of
    /// [`Self::create_vector_collection_with_params`].
    pub fn create_vector_collection_with_overrides(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        overrides: HnswOverrides,
        pq_rescore_oversampling: Option<u32>,
    ) -> Result<()> {
        if overrides.is_empty() && pq_rescore_oversampling.is_none() {
            return self.create_vector_collection_with_options(
                name,
                dimension,
                metric,
                storage_mode,
            );
        }
        let params = self.pinned_hnsw_params(dimension, overrides)?;
        self.create_vector_collection_with_params(
            name,
            dimension,
            metric,
            storage_mode,
            params,
            pq_rescore_oversampling,
        )
    }

    /// Creates a new vector collection with a fully specified
    /// [`HnswParams`] and an explicit `pq_rescore_oversampling` override.
    ///
    /// This is the most expressive vector constructor exposed by
    /// `Database`: callers pass every HNSW parameter — `max_connections`,
    /// `ef_construction`, `max_elements`, `alpha`, storage mode — via a
    /// single value, and override the PQ rescore factor explicitly rather
    /// than implicitly falling back to the engine default of `Some(4)`.
    /// Passing `pq_rescore_oversampling = None` keeps the persisted config
    /// in "no explicit override" mode so later migrations can recompute
    /// the factor from dataset shape.
    ///
    /// The storage mode argument wins over `hnsw_params.storage_mode` if
    /// they disagree — the field on `HnswParams` is a legacy denormalised
    /// copy that the engine keeps in sync with the collection-level value.
    ///
    /// The configured `[hnsw]` section is **not** consulted: `hnsw_params` is
    /// already a complete answer, and silently merging a deployment default
    /// into a fully specified value would make the result depend on a file the
    /// caller did not mention. Callers wanting the config as a base should
    /// build from [`HnswParams::from_config`] and adjust from there.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists
    /// or if the underlying directory cannot be created.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_vector_collection_with_params(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        hnsw_params: HnswParams,
        pq_rescore_oversampling: Option<u32>,
    ) -> Result<()> {
        self.create_vector(name, dimension, metric, storage_mode, |config| {
            config.hnsw_params = Some(hnsw_params);
            config.pq_rescore_oversampling = pq_rescore_oversampling;
        })
    }

    /// Creates a new vector collection with its settings, in one step: once
    /// the collection can be seen, or is found after a crash, it has them all.
    ///
    /// HNSW parameters are resolved as
    /// [`Self::create_vector_collection_with_overrides`] resolves them. With
    /// no setting given, it is [`Self::create_vector_collection_with_options`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::Error::Config`] for an HNSW parameter out of
    /// range before anything is created, or any error of
    /// [`Self::create_vector_collection_with_options`].
    pub fn create_vector_collection_with_settings(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        settings: VectorSettings,
    ) -> Result<()> {
        let pinned = if settings.hnsw.is_empty() {
            None
        } else {
            Some(self.pinned_hnsw_params(dimension, settings.hnsw)?)
        };
        self.create_vector(name, dimension, metric, storage_mode, |config| {
            if pinned.is_some() {
                config.pq_rescore_oversampling = None;
            }
            config.hnsw_params = pinned.or_else(|| self.resolve_hnsw_params(dimension, None, None));
            settings.lay_over(config);
        })
    }

    /// The parameters `overrides` pins, over those of the `[hnsw]` section
    /// and the auto-tuning for `dimension`.
    fn pinned_hnsw_params(&self, dimension: usize, overrides: HnswOverrides) -> Result<HnswParams> {
        let params = overrides.apply_to(HnswParams::from_config(dimension, &self.config.hnsw));
        params.validate()?;
        Ok(params)
    }

    /// Creates the vector collection `name` whose `config.json` is the
    /// default one of its shape as `set` leaves it.
    fn create_vector(
        &self,
        name: &str,
        dimension: usize,
        metric: DistanceMetric,
        storage_mode: StorageMode,
        set: impl FnOnce(&mut CollectionConfig),
    ) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        self.enforce_vector_dimension_limit(dimension)?;
        let path = reserved.directory()?;
        let inner = Collection::create_configured(path, dimension, metric, storage_mode, set)?;
        self.register_created(reserved, VectorCollection { inner }, || {
            CollectionType::Vector {
                dimension,
                metric,
                storage_mode,
            }
        })
    }

    /// Returns a `VectorCollection` by name.
    ///
    /// A name its registry does not hold is looked for on disk, under the
    /// name's lock: a collection directory put there while the database
    /// runs is opened once, registered, and returned from the registry
    /// afterwards. `None` when there is no such collection, when the one
    /// on disk is of another kind or cannot be opened (logged once as an
    /// error, and remembered: see [`Database::delete_collection`]), or
    /// when its directory is open under another name.
    #[must_use]
    pub fn get_vector_collection(&self, name: &str) -> Option<VectorCollection> {
        // Bound before the `if let`: the guard would otherwise stay alive for
        // the whole expression, and the disk fallback below takes `vector_colls`
        // for WRITE — one refactor away from a self-deadlock on a non-reentrant
        // `parking_lot` lock. A registered name is returned without its lock.
        let cached = self.vector_colls.read().get(name).cloned();
        if let Some(c) = cached {
            return Some(c);
        }
        self.open_from_disk(name)
    }
}
