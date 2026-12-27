//! HnswIndex constructors and initialization methods.

use super::{HnswIndex, HnswInner};
use crate::distance::DistanceMetric;
use crate::error::Result;
use crate::index::hnsw::params::HnswParams;
use crate::index::hnsw::sharded_mappings::ShardedMappings;
use parking_lot::{Mutex, RwLock};
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::atomic::AtomicU64;

impl HnswIndex {
    /// Creates a new HNSW index with auto-tuned parameters based on dimension.
    ///
    /// # Arguments
    ///
    /// * `dimension` - Vector dimension (e.g., 768 for OpenAI embeddings)
    /// * `metric` - Distance metric for similarity computation
    ///
    /// # Errors
    ///
    /// Returns an error if the HNSW graph allocation fails (invalid dimension
    /// or insufficient memory).
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::index::HnswIndex;
    /// use velesdb_core::DistanceMetric;
    ///
    /// let index = HnswIndex::new(768, DistanceMetric::Cosine)?;
    /// ```
    pub fn new(dimension: usize, metric: DistanceMetric) -> Result<Self> {
        let params = HnswParams::auto(dimension);
        Self::with_params(dimension, metric, params)
    }

    /// Creates a new HNSW index optimized for fast insert throughput.
    ///
    /// # Performance
    ///
    /// - **Faster inserts** than `new()` (M/2, ef/2; measured in `docs/BENCHMARKS.md`)
    /// - **Recall**: lower than with `new()`'s parameters (not measured)
    ///
    /// # Limitations
    ///
    /// Exact-distance features are off:
    ///
    /// - `search_with_quality` and `search_batch_parallel` skip their automatic
    ///   two-stage re-rank; an explicit `search_with_rerank` or
    ///   `search_with_rerank_quality` call still re-ranks, from the graph's
    ///   stored vectors (`search_with_rerank` from the caller's `rerank_k`
    ///   candidates, not the pool the index would size)
    /// - the same two answer any quality on an index of at most 100 vectors
    ///   from the graph instead of an exact scan; `SearchQuality::Perfect`
    ///   still scans every stored vector, on every path
    /// - `search_brute_force` falls back to a graph search, and
    ///   `brute_force_search_parallel` and the GPU scans return nothing;
    ///   `full_scan_with_bitmap` scans regardless
    /// - `vacuum()` is refused (returns an error)
    ///
    /// # Use Cases
    ///
    /// - High-velocity streaming data
    /// - Large-scale indexing where recall is more important than perfect precision
    ///
    /// # Errors
    ///
    /// Returns an error if the HNSW graph allocation fails.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::index::HnswIndex;
    /// use velesdb_core::DistanceMetric;
    ///
    /// // Fast insert mode: lighter graph params, exact-distance features off
    /// let index = HnswIndex::new_fast_insert(768, DistanceMetric::Cosine)?;
    /// ```
    pub fn new_fast_insert(dimension: usize, metric: DistanceMetric) -> Result<Self> {
        let params = HnswParams::fast_indexing(dimension);
        Self::with_params_internal(dimension, metric, params, false)
    }

    /// Creates a new HNSW index optimized for maximum insert throughput.
    ///
    /// # Trade-offs
    ///
    /// - **Faster inserts** than `new()` (M=12, ef=100 vs `auto()`'s
    ///   M=24/300 up to 256 dims, M=32/400 above; measured in `docs/BENCHMARKS.md`)
    /// - **Recall**: lower than with `new()`'s parameters (not measured)
    /// - **Best for**: Bulk loading, development, benchmarking
    ///
    /// After bulk loading, consider rebuilding with higher params for production.
    ///
    /// # Errors
    ///
    /// Returns an error if the HNSW graph allocation fails.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::index::HnswIndex;
    /// use velesdb_core::DistanceMetric;
    ///
    /// // Turbo mode: M=12, ef=100 for maximum insert speed
    /// let index = HnswIndex::new_turbo(768, DistanceMetric::Cosine)?;
    /// ```
    pub fn new_turbo(dimension: usize, metric: DistanceMetric) -> Result<Self> {
        let params = HnswParams::turbo();
        Self::with_params(dimension, metric, params)
    }

    /// Creates a new HNSW index with custom parameters.
    ///
    /// # Arguments
    ///
    /// * `dimension` - Vector dimension
    /// * `metric` - Distance metric
    /// * `params` - Custom HNSW parameters
    ///
    /// # Errors
    ///
    /// Returns an error if the HNSW graph allocation fails.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::index::HnswIndex;
    /// use velesdb_core::DistanceMetric;
    /// use velesdb_core::index::hnsw::HnswParams;
    ///
    /// let params = HnswParams {
    ///     max_connections: 32,
    ///     ef_construction: 400,
    ///     max_elements: 100_000,
    /// };
    /// let index = HnswIndex::with_params(768, DistanceMetric::Cosine, params)?;
    /// ```
    pub fn with_params(
        dimension: usize,
        metric: DistanceMetric,
        params: HnswParams,
    ) -> Result<Self> {
        Self::with_params_internal(dimension, metric, params, true)
    }

    /// Internal constructor with the exact-distance-features toggle
    /// (`enable_vector_storage`).
    ///
    /// Honours `params.storage_mode`: `RaBitQ` selects the binary-traversal
    /// backend; every other mode uses the Standard f32 backend (SQ8/Binary
    /// quantized caches live at the collection layer, not in this index).
    fn with_params_internal(
        dimension: usize,
        metric: DistanceMetric,
        params: HnswParams,
        enable_vector_storage: bool,
    ) -> Result<Self> {
        Self::with_params_in_dir(dimension, metric, params, enable_vector_storage, None)
    }

    /// Builds an index that may keep its f32 arena in `arena_dir`.
    ///
    /// The directory is remembered on the index, not just used here, because
    /// `vacuum` rebuilds the graph and has to put the replacement's arena
    /// somewhere too.
    ///
    /// # Errors
    ///
    /// Returns an error if the graph or its arena cannot be allocated.
    pub(crate) fn with_params_in_dir(
        dimension: usize,
        metric: DistanceMetric,
        params: HnswParams,
        enable_vector_storage: bool,
        arena_dir: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        // The policy gate. A mapped arena pays off only where traversal runs
        // on something other than the f32 — the quantized backends read it
        // solely to re-rank a bounded candidate set, so their pages can be
        // evicted freely. A `Full` graph traverses *on* the f32 and would
        // fault a page per hop, so it keeps its heap arena whatever the
        // caller offers (#2112).
        let arena_dir = match params.storage_mode {
            crate::StorageMode::RaBitQ | crate::StorageMode::SQ8 => arena_dir,
            _ => None,
        };
        let inner = HnswInner::build(&crate::index::hnsw::native_inner::InnerBuild {
            metric,
            max_connections: params.max_connections,
            max_elements: params.max_elements,
            ef_construction: params.ef_construction,
            dimension,
            storage_mode: params.storage_mode,
            alpha: params.alpha,
            arena_dir: arena_dir.as_deref(),
        })?;

        let mappings = ShardedMappings::with_capacity(
            crate::index::hnsw::params::presized_elements(params.max_elements),
        );

        Ok(Self {
            dimension,
            metric,
            inner: RwLock::new(ManuallyDrop::new(inner)),
            mappings,
            maintenance: Mutex::new(()),
            publishing: RwLock::new(()),
            saving: Mutex::new(()),
            enable_vector_storage,
            rerank_latency_target_us: AtomicU64::new(0),
            rerank_latency_ema_us: AtomicU64::new(0),
            io_holder: None,
            arena_dir,
        })
    }

    /// Creates a new HNSW index with fully customized parameters.
    ///
    /// This is the most flexible constructor, allowing control over all aspects.
    ///
    /// # Arguments
    ///
    /// * `dimension` - Vector dimension
    /// * `metric` - Distance metric
    /// * `params` - Custom HNSW parameters
    /// * `enable_vector_storage` - Whether exact-distance features are on: the
    ///   automatic two-stage re-rank, the exact scan of an index of at most
    ///   100 vectors (`Perfect` scans either way), `search_brute_force`,
    ///   `brute_force_search_parallel`, the GPU scans and `vacuum` (see
    ///   [`Self::new_fast_insert`]); the graph keeps its vectors either way
    ///
    /// # Errors
    ///
    /// Returns an error if the HNSW graph allocation fails.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use velesdb_core::index::HnswIndex;
    /// use velesdb_core::DistanceMetric;
    /// use velesdb_core::index::hnsw::HnswParams;
    ///
    /// // Full control: custom params + fast insert mode
    /// let params = HnswParams::auto(768);
    /// let index = HnswIndex::with_params_full(768, DistanceMetric::Cosine, params, false)?;
    /// ```
    pub fn with_params_full(
        dimension: usize,
        metric: DistanceMetric,
        params: HnswParams,
        enable_vector_storage: bool,
    ) -> Result<Self> {
        Self::with_params_internal(dimension, metric, params, enable_vector_storage)
    }

    /// Loads an HNSW index from disk.
    ///
    /// Respects the persisted `meta.storage_mode` (a `RaBitQ` index reloads
    /// with the `RaBitQ` backend) and, when the backend is `RaBitQ`, installs
    /// the trained quantizer from `<path>/rabitq.idx` if present.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the index directory
    /// * `dimension` - Expected vector dimension (for API compatibility, read from metadata)
    /// * `metric` - Distance metric (for API compatibility, read from metadata)
    ///
    /// # Errors
    ///
    /// Returns an error if the file doesn't exist or is corrupted.
    pub fn load<P: AsRef<Path>>(
        path: P,
        _dimension: usize,
        _metric: DistanceMetric,
    ) -> std::result::Result<Self, std::io::Error> {
        Self::load_inner(path.as_ref(), None)
    }

    /// Loads an HNSW index honouring a collection-level storage mode.
    ///
    /// The backend mode is the persisted `meta.storage_mode`, upgraded to
    /// `RaBitQ` when `desired_mode` requests it. The upgrade covers the case
    /// where `TRAIN QUANTIZER 'rabitq'` flipped the collection storage mode
    /// AFTER the last index save (the persisted meta still says `Full`).
    ///
    /// # Errors
    ///
    /// Returns an error if the file doesn't exist or is corrupted.
    pub(crate) fn load_with_storage_mode<P: AsRef<Path>>(
        path: P,
        desired_mode: crate::StorageMode,
    ) -> std::result::Result<Self, std::io::Error> {
        Self::load_inner(path.as_ref(), Some(desired_mode))
    }

    /// Shared load pipeline for [`Self::load`] / [`Self::load_with_storage_mode`].
    ///
    /// When the resulting backend is `RaBitQ`, the trained quantizer persisted
    /// at `<path>/rabitq.idx` is installed, re-encoding every loaded vector in
    /// `NodeId` order — an O(n·d) cost at open, same class as gap recovery.
    fn load_inner(
        path: &Path,
        desired_mode: Option<crate::StorageMode>,
    ) -> std::result::Result<Self, std::io::Error> {
        use crate::index::hnsw::persistence;

        let meta = persistence::load_meta(path)?;
        // A quantized desired mode wins over the persisted meta: it covers
        // `TRAIN QUANTIZER` flipping the collection storage mode AFTER the
        // last index save (the persisted meta still says `Full`).
        let storage_mode = match desired_mode {
            Some(mode @ (crate::StorageMode::RaBitQ | crate::StorageMode::SQ8)) => mode,
            _ => meta.storage_mode,
        };

        // Load HNSW graph (caller-specific — see persistence::load_sidecars).
        let inner = HnswInner::file_load_with_storage_mode(
            path,
            "native_hnsw",
            meta.metric,
            meta.dimension,
            storage_mode,
        )?;

        // Mappings (+ legacy vectors-file consistency check) in one shared
        // call (RF-DEDUP #448 Group C). The graph's own ContiguousVectors —
        // loaded above — is the single vector store; its count bounds every
        // mapped internal index.
        let graph_vector_count =
            inner.with_contiguous_vectors(crate::perf_optimizations::ContiguousVectors::len);
        let mappings = persistence::load_sidecars(path, &meta, graph_vector_count)?;

        let index = Self {
            dimension: meta.dimension,
            metric: meta.metric,
            inner: RwLock::new(ManuallyDrop::new(inner)),
            mappings,
            maintenance: Mutex::new(()),
            publishing: RwLock::new(()),
            saving: Mutex::new(()),
            enable_vector_storage: meta.enable_vector_storage,
            rerank_latency_target_us: AtomicU64::new(0),
            rerank_latency_ema_us: AtomicU64::new(0),
            io_holder: None,
            arena_dir: Some(path.to_path_buf()),
        };

        #[cfg(feature = "persistence")]
        index.install_persisted_rabitq(path)?;
        #[cfg(feature = "persistence")]
        index.install_persisted_sq8(path)?;

        Ok(index)
    }

    /// Installs `<path>/rabitq.idx` into the `RaBitQ` backend, when both exist.
    ///
    /// No-op for the Standard backend or when the file is absent.
    // The guard spans the mode check and the install so the two cannot be
    // separated by a concurrent (re)configuration; this runs once, at open.
    #[expect(clippy::significant_drop_tightening)]
    #[cfg(feature = "persistence")]
    fn install_persisted_rabitq(&self, path: &Path) -> std::io::Result<()> {
        let inner = self.inner.read();
        if inner.storage_mode() != crate::StorageMode::RaBitQ {
            return Ok(());
        }
        let Some(rabitq) =
            crate::quantization::RaBitQIndex::load(path).map_err(std::io::Error::other)?
        else {
            return Ok(());
        };
        // Warn-and-degrade like the collection-level restore: a stale or
        // foreign rabitq.idx must not make the index un-openable — search
        // stays on exact f32 distances instead.
        if rabitq.dimension != self.dimension {
            tracing::warn!(
                rabitq_dim = rabitq.dimension,
                index_dim = self.dimension,
                "rabitq.idx dimension mismatch; quantizer not installed"
            );
            return Ok(());
        }
        inner
            .install_trained_rabitq(std::sync::Arc::new(rabitq))
            .map_err(std::io::Error::other)?;
        Ok(())
    }

    /// Installs `<path>/sq8.idx` into the SQ8 backend, when both exist.
    ///
    /// No-op for other backends or when the file is absent — mirror of
    /// [`Self::install_persisted_rabitq`].
    // Same open-time atomicity as install_persisted_rabitq above.
    #[expect(clippy::significant_drop_tightening)]
    #[cfg(feature = "persistence")]
    fn install_persisted_sq8(&self, path: &Path) -> std::io::Result<()> {
        let inner = self.inner.read();
        if inner.storage_mode() != crate::StorageMode::SQ8 {
            return Ok(());
        }
        let Some(quantizer) = crate::index::hnsw::native::ScalarQuantizer::load(path)
            .map_err(std::io::Error::other)?
        else {
            return Ok(());
        };
        // Warn-and-degrade like the collection-level restore: a stale or
        // foreign sq8.idx must not make the index un-openable — search
        // stays on exact f32 distances instead.
        if quantizer.dimension != self.dimension {
            tracing::warn!(
                sq8_dim = quantizer.dimension,
                index_dim = self.dimension,
                "sq8.idx dimension mismatch; quantizer not installed"
            );
            return Ok(());
        }
        inner
            .install_trained_sq8(std::sync::Arc::new(quantizer))
            .map_err(std::io::Error::other)?;
        Ok(())
    }

    /// Saves the HNSW index to disk.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the index directory
    ///
    /// Runs beside searches, writes and a [`Self::vacuum`]'s rebuild. The
    /// mappings it writes are copied under the read guard the graph is dumped
    /// under, before the dump, so each id they name resolves to a slot of the
    /// saved graph holding that id's vector (#2262). Two saves of this index
    /// run one at a time: they would rewrite the same files under one
    /// generation.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    pub fn save<P: AsRef<Path>>(&self, path: P) -> std::result::Result<(), std::io::Error> {
        std::fs::create_dir_all(&path)?;
        self.save_in(path.as_ref())
    }

    /// [`Self::save`] into the directory `path`, which it does not make: the
    /// one of a collection that is gone does not come back.
    pub(crate) fn save_in(&self, path: &Path) -> std::result::Result<(), std::io::Error> {
        use crate::index::hnsw::persistence::{self, HnswMeta};

        // Held to the end: see `saving`.
        let _saving = self.saving.lock();

        // #617: stamp every on-disk artefact with the same monotonic generation
        // so that a crash between any two renames (graph, mappings, vectors,
        // meta) is detectable on reload. Errors are propagated rather than
        // silently resetting to generation 1 on corrupted meta (Devin #618
        // follow-up).
        let new_gen = persistence::next_generation(path)?;

        // Dump the HNSW graph, with the mappings copied under the same guard,
        // before it (see `persistence::dump_graph`).
        let (mappings, storage_mode) = {
            let inner = self.inner.read();
            persistence::dump_graph(&inner, &self.mappings, path, "native_hnsw")?
        };

        // Graph-generation marker is written IMMEDIATELY after the graph dump
        // and BEFORE the sidecars, so any crash after the graph rename leaves
        // the marker at the new generation while the sidecars still stamp the
        // old one — `load_sidecars` detects the mismatch.
        persistence::save_graph_generation(path, new_gen)?;

        // Mappings + meta in one shared call (RF-DEDUP #448 Group C).
        // The actual backend storage mode is persisted so save/load round-trips
        // (a RaBitQ index reloads with the RaBitQ backend).
        persistence::save_sidecars(
            path,
            mappings,
            &HnswMeta {
                dimension: self.dimension,
                metric: self.metric,
                enable_vector_storage: self.enable_vector_storage,
                storage_mode,
                // `save_sidecars` overwrites this with `new_gen` (#617).
                generation: 0,
            },
            new_gen,
        )
    }

    /// Returns the vector dimension.
    #[inline]
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.dimension
    }

    /// Returns the distance metric.
    #[inline]
    #[must_use]
    pub fn metric(&self) -> DistanceMetric {
        self.metric
    }

    /// Returns the number of vectors in the index.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.mappings.len()
    }

    /// Returns true if the index is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }

    /// Returns whether exact-distance features are on — `false` for an index
    /// built with [`Self::new_fast_insert`] or `with_params_full(.., false)`, and
    /// for one loaded from such an index's files. The graph stores its vectors
    /// either way.
    #[inline]
    #[must_use]
    pub fn has_vector_storage(&self) -> bool {
        self.enable_vector_storage
    }

    /// Installs a trained `RaBitQ` quantizer into the live backend.
    ///
    /// Returns `Ok(true)` when the backend is `RaBitQ` and the quantizer was
    /// installed (existing vectors re-encoded in `NodeId` order, O(n·d)),
    /// `Ok(false)` when the backend is Standard (no-op).
    ///
    /// # Errors
    ///
    /// Returns an error if re-encoding a stored vector fails.
    #[cfg(feature = "persistence")]
    pub(crate) fn install_trained_rabitq(
        &self,
        rabitq: std::sync::Arc<crate::quantization::RaBitQIndex>,
    ) -> crate::error::Result<bool> {
        self.inner.read().install_trained_rabitq(rabitq)
    }

    /// Returns true when the backend is `RaBitQ` with a trained quantizer.
    #[cfg(feature = "persistence")]
    #[must_use]
    pub(crate) fn is_rabitq_quantizer_trained(&self) -> bool {
        self.inner.read().is_rabitq_quantizer_trained()
    }

    /// Returns the trained `RaBitQ` quantizer, if any (`RaBitQ` backend only).
    ///
    /// Used by the collection flush path to persist a lazily-trained
    /// quantizer to `rabitq.idx` (parity with the PQ codebook flush).
    #[cfg(feature = "persistence")]
    #[must_use]
    pub(crate) fn rabitq_quantizer(
        &self,
    ) -> Option<std::sync::Arc<crate::quantization::RaBitQIndex>> {
        self.inner.read().rabitq_quantizer()
    }

    /// Installs a trained SQ8 quantizer into the live backend.
    ///
    /// Returns `Ok(true)` when the backend is SQ8 and the quantizer was
    /// installed (existing vectors re-encoded in `NodeId` order, O(n·d)),
    /// `Ok(false)` for any other backend (no-op).
    ///
    /// # Errors
    ///
    /// Returns an error if re-encoding a stored vector fails.
    #[cfg(feature = "persistence")]
    pub(crate) fn install_trained_sq8(
        &self,
        quantizer: std::sync::Arc<crate::index::hnsw::native::ScalarQuantizer>,
    ) -> crate::error::Result<bool> {
        self.inner.read().install_trained_sq8(quantizer)
    }

    /// Returns true when the backend is SQ8 with a trained quantizer.
    #[cfg(feature = "persistence")]
    #[must_use]
    pub(crate) fn is_sq8_quantizer_trained(&self) -> bool {
        self.inner.read().is_sq8_quantizer_trained()
    }

    /// Returns the trained SQ8 quantizer, if any (SQ8 backend only).
    ///
    /// Used by the collection flush path to persist a lazily-trained
    /// quantizer to `sq8.idx` (parity with the `RaBitQ` flush).
    #[cfg(feature = "persistence")]
    #[must_use]
    pub(crate) fn sq8_quantizer(
        &self,
    ) -> Option<std::sync::Arc<crate::index::hnsw::native::ScalarQuantizer>> {
        self.inner.read().sq8_quantizer()
    }

    /// Returns `true` when this index runs a quantized backend (`RaBitQ` or
    /// SQ8) whose positional code store requires inserts to flow through the
    /// backend itself.
    pub(crate) fn is_quantized_backend(&self) -> bool {
        self.inner.read().is_quantized_backend()
    }
}
