//! Codec-generic quantized-precision HNSW backend.
//!
//! One state machine, two codecs: graph traversal runs on a compact encoded
//! form of every vector (`RaBitQ` bits or SQ8 bytes) and the final top-k is
//! re-ranked with exact float32 distances from the inner [`NativeHnsw`]
//! vector store. The concurrency contract (install gate, positional store,
//! lock order) lives here exactly once; codecs only supply the encoding and
//! the traversal distance.
//!
//! # Architecture
//!
//! `QuantizedPrecisionHnsw<D, C>` owns two pieces:
//!
//! - `inner: NativeHnsw<D>` — graph structure plus the float32 vectors
//!   the re-rank reads;
//! - `codes` — a quantizer, trained on the rows of the graph
//!   ([`super::quantized_fit`]) or installed from a persisted artifact, and the
//!   positional codes by it, entry N holding node N's code.
//!
//! Concrete backends are type aliases over this struct:
//! [`RaBitQPrecisionHnsw`](super::rabitq_precision::RaBitQPrecisionHnsw)
//! (binary, 1 bit per dimension) and
//! [`Sq8PrecisionHnsw`](super::sq8_precision::Sq8PrecisionHnsw) (int8, 1 byte per dimension).
//! Graph traversal logic is in [`super::quantized_traversal`].

use super::admitted::{Admitted, Cut, Sure};
use super::distance::DistanceEngine;
use super::graph::NativeHnsw;
use super::layer::NodeId;
use super::quantized_fit::{Encoded, SAMPLE};
use super::quantized_traversal::Codes;
use super::quantized_trial::LeastWidths;
use crate::DistanceMetric;
use parking_lot::RwLock;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

/// Encoding + traversal-distance provider for [`QuantizedPrecisionHnsw`].
///
/// A codec owns three decisions and nothing else:
///
/// 1. **What a trained quantizer is** and how it encodes an f32 vector into
///    the positional [`Self::Store`].
/// 2. **What the traversal distance is** ([`Self::Dist`], lower = closer;
///    the type must be totally ordered so the search heaps stay coherent).
/// 3. **Which vector form it encodes** ([`Self::ENCODES_PREPARED`]): the raw
///    caller slice, or the prepared form the inner graph actually stores
///    (cosine engines pre-normalize on insert). A codec whose traversal
///    compares codes against a code of the *stored* vector must encode the
///    prepared form, or cosine collections would compare normalized codes
///    against raw-query codes.
///
/// The state machine calls every method under the locking contract described
/// on [`QuantizedPrecisionHnsw`]; codec implementations must not take locks.
pub trait TraversalCodec: Send + Sync + 'static {
    /// Trained quantizer (rotation/centroid for `RaBitQ`, minimums and scale
    /// for SQ8). Shared read-only after installation.
    type Quantizer: Send + Sync;
    /// Positional encoded-vector storage: entry N holds node N's code.
    type Store: Send + Sync;
    /// Query prepared once per search for repeated distance evaluations.
    type Prepared;
    /// Traversal distance. Lower is closer; total order required.
    type Dist: Copy + Ord;

    /// Sentinel greater than every real distance (nothing reads it).
    const MAX_DIST: Self::Dist;
    /// How many times as wide as its `ef_search` a search by codes walks, to find
    /// what one by the vectors would.
    const WIDENING: usize = 1;
    /// Default oversampling ratio: a search by codes walks at least `k * ratio` wide.
    const DEFAULT_OVERSAMPLING: usize;
    /// Default minimum index size before quantized traversal activates —
    /// below it the encode/prepare overhead dominates and search falls back
    /// to exact f32.
    const DEFAULT_MIN_INDEX_SIZE: usize;
    /// `true` when the codec encodes the prepared (stored) vector form,
    /// `false` when it encodes the raw caller slice.
    const ENCODES_PREPARED: bool;

    /// Returns whether the codec's traversal distance preserves the metric's
    /// nearest-neighbor ordering. On an unsupported metric the backend stays
    /// a plain f32 pass-through: no buffering, no training, no encoded store.
    fn supports_metric(metric: DistanceMetric) -> bool;

    /// Returns whether [`Self::train`] is available in this build (`RaBitQ`
    /// training needs the persistence feature's rayon dependency). When
    /// `false` nothing is trained and search stays on exact f32 distances.
    fn can_train() -> bool;

    /// Trains a quantizer from rows of the graph. Only called when
    /// [`Self::can_train`] is `true` and `samples` is non-empty.
    ///
    /// # Errors
    ///
    /// Returns an error when the underlying training algorithm fails
    /// (degenerate sample set, dimension mismatch).
    fn train(samples: &[Vec<f32>]) -> crate::error::Result<Self::Quantizer>;

    /// Creates an empty positional store with room for `capacity` codes.
    fn new_store(
        quantizer: &Arc<Self::Quantizer>,
        dimension: usize,
        capacity: usize,
    ) -> Self::Store;

    /// [`Self::new_store`], for a graph that ranks its rows by `metric`. A
    /// codec whose codes rank differently from one metric to another needs it.
    fn new_store_for(
        _metric: DistanceMetric,
        quantizer: &Arc<Self::Quantizer>,
        dimension: usize,
        capacity: usize,
    ) -> Self::Store {
        Self::new_store(quantizer, dimension, capacity)
    }

    /// Encodes `vector` and appends its code to the store.
    ///
    /// # Errors
    ///
    /// Returns an error when encoding fails (e.g. dimension mismatch between
    /// the quantizer and the vector).
    fn encode_push(
        quantizer: &Self::Quantizer,
        vector: &[f32],
        store: &mut Self::Store,
    ) -> crate::error::Result<()>;

    /// A quantizer trained on `samples`, rows of the graph, when `quantizer` no longer
    /// suits them. `None` when it does, or when the codec never trains again.
    ///
    /// # Errors
    ///
    /// As [`Self::train`].
    fn retrained(
        _quantizer: &Self::Quantizer,
        _samples: &[Vec<f32>],
    ) -> crate::error::Result<Option<Self::Quantizer>> {
        Ok(None)
    }

    /// Prepares a query for repeated traversal-distance evaluations.
    ///
    /// `raw` is the caller's slice, `prepared` the form the inner graph
    /// stores (they differ only for pre-normalized cosine engines). A codec
    /// uses whichever matches its [`Self::ENCODES_PREPARED`] contract.
    /// Returning `None` makes the search exact f32.
    fn prepare(
        quantizer: &Self::Quantizer,
        store: &Self::Store,
        raw: &[f32],
        prepared: &[f32],
    ) -> Option<Self::Prepared>;

    /// Traversal distance from the prepared query to node `node`'s code.
    ///
    /// Returns `None` when the node has no code (inserted before training,
    /// not yet encoded) — the traversal then skips it.
    fn distance(
        quantizer: &Self::Quantizer,
        store: &Self::Store,
        prepared: &Self::Prepared,
        node: NodeId,
    ) -> Option<Self::Dist>;

    /// The best score under `metric` that a row at `distance` by the codes has by its
    /// vector, but by exception. It is no better for a row at a greater distance.
    /// `None` when the codes do not bound it: every row found is then ranked by its
    /// vector.
    fn best_score(
        _query: &Self::Prepared,
        _metric: DistanceMetric,
        _distance: Self::Dist,
    ) -> Option<f32> {
        None
    }
}

/// Quantized-traversal HNSW index with exact float32 re-ranking.
///
/// Graph traversal uses the codec's compact distances; the final top-k is
/// re-ranked with exact float32 distances from the inner `NativeHnsw`
/// vector store. All returned scores are in user-visible metric space
/// (`transform_score` applied).
pub struct QuantizedPrecisionHnsw<D: DistanceEngine, C: TraversalCodec> {
    /// Inner HNSW index (graph + float32 vectors).
    pub(in crate::index::hnsw) inner: NativeHnsw<D>,
    /// The quantizer and the codes by it, once trained.
    pub(super) codes: RwLock<Option<Encoded<C>>>,
    /// Vector dimension.
    pub(super) dimension: usize,
    /// The size of the graph at which to hold the quantizer against its rows.
    pub(super) next_look: AtomicUsize,
    /// How wide a search must be to go by the codes: none is enough before there are any.
    pub(super) least_widths: LeastWidths,
    /// Held for reading by an insertion, and for writing by what codes every row:
    /// the codes are positional, and one row missed would shift all the next.
    pub(super) install_gate: RwLock<()>,
    /// Whether the codec supports this index's metric (fixed at
    /// construction). When `false` the backend is a plain f32 pass-through.
    codec_enabled: bool,
}

impl<D: DistanceEngine, C: TraversalCodec> QuantizedPrecisionHnsw<D, C> {
    /// Creates a new quantized-precision HNSW index with the default alpha.
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage pre-allocation fails.
    pub fn new(
        distance: D,
        dimension: usize,
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
    ) -> crate::error::Result<Self> {
        Self::new_with_alpha(
            distance,
            dimension,
            max_connections,
            ef_construction,
            max_elements,
            super::graph::DEFAULT_ALPHA,
        )
    }

    /// Creates a new quantized-precision HNSW index with a custom alpha.
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage pre-allocation fails.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_alpha(
        distance: D,
        dimension: usize,
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
        alpha: f32,
    ) -> crate::error::Result<Self> {
        Self::with_optional_arena_dir(
            distance,
            dimension,
            max_connections,
            ef_construction,
            max_elements,
            alpha,
            None,
        )
    }

    /// As [`new_with_alpha`], with the f32 arena optionally living in a file.
    ///
    /// This backend is exactly the case the mapped arena was built for: the
    /// base layer is traversed by `store` (the codes), and a search reads the
    /// f32 in `inner` for two things: the way down the upper layers, which hold
    /// about one row in `max_connections`, and `ranked_by_vectors`, on the rows
    /// the codes found. The other pages of the arena can be
    /// evicted, which drops the resident floor from `f32 + graph + codes` to
    /// little more than `graph + codes` (#2112).
    ///
    /// `None` keeps the heap arena, which is what a collection without a
    /// directory gets.
    ///
    /// [`new_with_alpha`]: Self::new_with_alpha
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage pre-allocation or mapping fails.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::index::hnsw) fn with_optional_arena_dir(
        distance: D,
        dimension: usize,
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
        alpha: f32,
        arena_dir: Option<&std::path::Path>,
    ) -> crate::error::Result<Self> {
        let codec_enabled = C::supports_metric(distance.metric());
        Ok(Self {
            inner: Self::build_inner_graph(
                distance,
                max_connections,
                ef_construction,
                max_elements,
                dimension,
                alpha,
                arena_dir,
            )?,
            codes: RwLock::new(None),
            dimension,
            next_look: AtomicUsize::new(SAMPLE.min(max_elements)),
            least_widths: LeastWidths::without_codes(),
            install_gate: RwLock::new(()),
            codec_enabled,
        })
    }

    /// Builds the f32 graph, mapped or heap-backed.
    ///
    /// Split out so `with_optional_arena_dir` stays one construction
    /// expression rather than branching around the whole struct literal.
    ///
    /// # Errors
    ///
    /// Returns an error if vector storage pre-allocation or mapping fails.
    #[allow(clippy::too_many_arguments)]
    fn build_inner_graph(
        distance: D,
        max_connections: usize,
        ef_construction: usize,
        max_elements: usize,
        dimension: usize,
        alpha: f32,
        arena_dir: Option<&std::path::Path>,
    ) -> crate::error::Result<NativeHnsw<D>> {
        #[cfg(feature = "persistence")]
        if let Some(dir) = arena_dir {
            return NativeHnsw::new_file_backed_with_alpha(
                distance,
                max_connections,
                ef_construction,
                max_elements,
                dimension,
                alpha,
                dir,
            );
        }
        #[cfg(not(feature = "persistence"))]
        let _ = arena_dir;
        NativeHnsw::new_with_dimension_and_alpha(
            distance,
            max_connections,
            ef_construction,
            max_elements,
            dimension,
            alpha,
        )
    }

    /// Creates a quantized-precision HNSW from a pre-loaded `NativeHnsw` graph.
    ///
    /// The quantizer is not trained: install one, or let the next insertion train
    /// it on the rows of the graph once they are enough. Until then, search
    /// falls back to standard f32 distances.
    #[must_use]
    pub fn from_inner(inner: NativeHnsw<D>, dimension: usize) -> Self {
        let codec_enabled = C::supports_metric(inner.distance.metric());
        Self {
            inner,
            codes: RwLock::new(None),
            dimension,
            next_look: AtomicUsize::new(SAMPLE),
            least_widths: LeastWidths::without_codes(),
            install_gate: RwLock::new(()),
            codec_enabled,
        }
    }

    /// Returns the number of elements in the index.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns true if the index is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Returns true if the quantizer is trained.
    #[must_use]
    pub fn is_quantizer_trained(&self) -> bool {
        self.codes.read().is_some()
    }

    /// Inserts a vector into the index.
    ///
    /// Once the graph holds enough rows, a quantizer is trained on them, and every
    /// row has a code from then on.
    ///
    /// Uses interior mutability so the index can be shared across threads.
    ///
    /// # Errors
    ///
    /// Returns an error if allocation, insertion, or encoding fails.
    pub fn insert(&self, vector: &[f32]) -> crate::error::Result<NodeId> {
        debug_assert_eq!(vector.len(), self.dimension);

        if !self.codec_enabled {
            return self.inner.insert(vector);
        }

        let node_id = self.insert_with_its_code(vector)?;
        // Out of the gate: a fit takes it for writing.
        self.fit_when_due();
        Ok(node_id)
    }

    /// The vector form this codec encodes: the prepared (stored) one when
    /// [`TraversalCodec::ENCODES_PREPARED`], else the raw caller slice.
    ///
    /// Cosine engines pre-normalize on insert, so a codec whose traversal
    /// compares codes symmetrically must encode the stored form or its
    /// live-built codes would describe a different space than the ones the
    /// restore path rebuilds from storage.
    fn encode_source<'a>(&self, vector: &'a [f32]) -> std::borrow::Cow<'a, [f32]> {
        if C::ENCODES_PREPARED {
            self.inner.prepare_query(vector)
        } else {
            std::borrow::Cow::Borrowed(vector)
        }
    }

    /// Inserts a row, and its code once the codes are fitted.
    // The codes are write-locked across the insertion: the code of a node lands at
    // its place, and no search sees the node without it. Order: gate, codes, then
    // the locks of the graph, as a search takes them.
    fn insert_with_its_code(&self, vector: &[f32]) -> crate::error::Result<NodeId> {
        let encode_src = self.encode_source(vector);
        let _gate = self.install_gate.read();
        let mut codes = self.codes.write();
        let Some(encoded) = codes.as_mut() else {
            drop(codes);
            return self.inner.insert(vector);
        };
        let node_id = self.inner.insert(vector)?;
        C::encode_push(&encoded.quantizer, &encode_src, &mut encoded.store)?;
        Ok(node_id)
    }

    /// Searches for k nearest neighbors using quantized-precision.
    ///
    /// If the quantizer is trained, uses codec distances for graph traversal
    /// and re-ranks with exact float32 distances. Otherwise, falls back to
    /// standard float32 search.
    ///
    /// All returned distances are in user-visible metric space
    /// (`transform_score` applied).
    #[must_use]
    pub fn search(&self, query: &[f32], k: usize, ef_search: usize) -> Vec<(NodeId, f32)> {
        self.search_admitted(query, Cut::At(k), Sure::of(k), ef_search, |_| true)
            .nodes
    }

    /// [`Self::search`] among the nodes `admits` lets through. Only those are ranked
    /// by their vectors.
    #[must_use]
    pub(in crate::index::hnsw) fn search_admitted(
        &self,
        query: &[f32],
        cut: Cut,
        sure: Sure,
        ef_search: usize,
        admits: impl Fn(NodeId) -> bool,
    ) -> Admitted {
        let bounds = (C::DEFAULT_OVERSAMPLING, C::DEFAULT_MIN_INDEX_SIZE);
        self.search_within(bounds, query, cut, sure, ef_search, admits)
    }

    /// [`Self::search`] with explicit oversampling and activation bounds.
    #[must_use]
    pub(in crate::index::hnsw) fn search_bounded(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
        oversampling_ratio: usize,
        min_index_size: usize,
    ) -> Vec<(NodeId, f32)> {
        let bounds = (oversampling_ratio, min_index_size);
        self.search_within(bounds, query, Cut::At(k), Sure::of(k), ef_search, |_| true)
            .nodes
    }

    /// Searches by the codes, `k * oversampling_ratio` wide at least.
    ///
    /// Searches by the vectors when the codec does not support the metric, the
    /// quantizer is untrained, the index holds fewer than `min_index_size` vectors (the
    /// prepare/encode overhead dominates at low vector counts), or the codes leave too
    /// many searches as wide in doubt. So it does when they leave this one in doubt.
    pub(super) fn search_within(
        &self,
        (oversampling_ratio, min_index_size): (usize, usize),
        query: &[f32],
        cut: Cut,
        sure: Sure,
        ef_search: usize,
        admits: impl Fn(NodeId) -> bool,
    ) -> Admitted {
        let by_codes = self.width_by_codes((oversampling_ratio, min_index_size), cut, ef_search);
        // The search by the vectors is as wide as that by the codes it stands in for:
        // `width` told the caller how many rows to expect of it.
        let width = by_codes.unwrap_or_else(|| cut.width(ef_search));
        by_codes
            .and_then(|width| self.search_by_codes(query, (cut, sure), width, &admits))
            .unwrap_or_else(|| self.search_by_vectors(query, cut, width, admits))
    }

    /// How wide a search by the codes is, `None` when it goes by the vectors from the
    /// start.
    // Takes no lock: a search asks several times, and an insertion holds the codes from
    // its beginning to its end.
    pub(super) fn width_by_codes(
        &self,
        (oversampling_ratio, min_index_size): (usize, usize),
        cut: Cut,
        ef_search: usize,
    ) -> Option<usize> {
        let least = cut.k().saturating_mul(oversampling_ratio);
        let width = cut.width(ef_search.saturating_mul(C::WIDENING).max(least));
        let goes_by_codes = self.codec_enabled
            && self.inner.len() >= min_index_size
            && width >= self.least_widths.of(cut.k(), self.inner.len());
        goes_by_codes.then_some(width)
    }

    /// How wide the walk of [`Self::search_admitted`] is.
    pub(in crate::index::hnsw) fn width(&self, cut: Cut, ef_search: usize) -> usize {
        let bounds = (C::DEFAULT_OVERSAMPLING, C::DEFAULT_MIN_INDEX_SIZE);
        self.width_by_codes(bounds, cut, ef_search)
            .unwrap_or_else(|| cut.width(ef_search))
    }

    /// The search of the graph by its vectors, with the scores of the metric.
    pub(super) fn search_by_vectors(
        &self,
        query: &[f32],
        cut: Cut,
        ef_search: usize,
        admits: impl Fn(NodeId) -> bool,
    ) -> Admitted {
        let width = cut.width(ef_search);
        let found = self.inner.search(query, width, width);
        let score = |distance| self.inner.transform_score(distance);
        Admitted::of(&found, cut, width, admits, score)
    }

    /// Trains the quantizer on the rows there are, if it is not trained.
    ///
    /// Useful with fewer rows than a training waits for.
    ///
    /// # Errors
    ///
    /// Returns an error if training or encoding fails.
    pub fn force_train_quantizer(&self) -> crate::error::Result<()> {
        if !self.codec_enabled || !C::can_train() {
            return Ok(());
        }
        let _gate = self.install_gate.write();
        if self.is_quantizer_trained() || self.is_empty() {
            return Ok(());
        }
        self.code_rows_by(Arc::new(C::train(&self.sample(SAMPLE))?))
    }

    /// Returns the trained quantizer, if any.
    ///
    /// Used by vacuum/rebuild and flush paths to carry the trained quantizer
    /// over to a freshly built backend or to disk via
    /// [`Self::install_trained_quantizer`].
    #[must_use]
    pub fn trained_quantizer(&self) -> Option<Arc<C::Quantizer>> {
        let codes = self.codes.read();
        codes.as_ref().map(|codes| Arc::clone(&codes.quantizer))
    }

    /// Installs a pre-trained quantizer (e.g. loaded from a persisted
    /// artifact or trained by `TRAIN QUANTIZER`) and codes every row of the
    /// graph by it, whatever quantizer was there.
    ///
    /// One that no longer suits the rows of a graph large enough to train on
    /// ([`TraversalCodec::retrained`]) is replaced by one trained on them.
    ///
    /// Returns whether a quantizer is now in use. It is not when the codec does
    /// not support the metric of the graph.
    ///
    /// # Cost
    ///
    /// One encoding per row. Insertions wait for it; searches do not.
    ///
    /// # Errors
    ///
    /// Returns an error if encoding any stored vector fails (e.g. dimension
    /// mismatch between the quantizer and this index).
    // The gate is held to the end: a row inserted meanwhile would have no code.
    pub fn install_trained_quantizer(
        &self,
        quantizer: Arc<C::Quantizer>,
    ) -> crate::error::Result<bool> {
        if !self.codec_enabled {
            tracing::debug!("codec does not support this metric; quantizer not installed");
            return Ok(false);
        }
        let _gate = self.install_gate.write();
        let better = if self.len() < SAMPLE {
            None
        } else {
            C::retrained(&quantizer, &self.sample(SAMPLE))?
        };
        self.code_rows_by(better.map_or(quantizer, Arc::new))?;
        Ok(true)
    }

    /// Reorders the graph for cache locality and rebuilds the store to match.
    ///
    /// The inner pass renumbers every node, and this backend's store is
    /// positional — entry N holds node N's code — so a reorder that stopped
    /// at the graph would leave every code describing a different vector
    /// than the node it is read for. Traversal then walks a graph scored on
    /// unrelated codes while the re-rank reports honest distances for
    /// whatever that walk reached, so nothing downstream looks wrong:
    /// measured at 2 000 x 64-d, recall@10 went from 1.000 to **0.000**
    /// with no error anywhere (#2112).
    ///
    /// The store is rebuilt by re-encoding rather than permuted. Encoding is
    /// deterministic, so the two produce the same store, and re-encoding
    /// reuses the path that `install_trained_quantizer` already relies on
    /// instead of adding a positional-permutation duty to every codec — one
    /// more place a future store shape could get it wrong.
    ///
    /// A no-op beyond the graph pass when the backend is untrained or the
    /// codec is disabled for this metric: there is no store to hold aligned.
    ///
    /// # Locking
    ///
    /// The install gate (write) waits for the running insertions. The codes are
    /// write-locked before the first node is renumbered and until the new ones are
    /// there, so no search reads the code of another node.
    ///
    /// # Errors
    ///
    /// Returns an error if the graph pass fails; no node has moved then. A row
    /// that cannot be encoded is none: the nodes have moved, and the caller needs
    /// the answer to follow them. The graph is left without codes, its searches
    /// use the vectors, and the log says so.
    // Both guards span the whole reorder: see "Locking".
    #[expect(clippy::significant_drop_tightening)]
    pub(in crate::index::hnsw) fn reorder_for_locality(
        &self,
    ) -> crate::error::Result<Option<Vec<usize>>> {
        let _gate = self.install_gate.write();
        let mut codes = self.codes.write();

        let Some(old_to_new) = self.inner.reorder_for_locality()? else {
            return Ok(None);
        };
        if let Some(quantizer) = codes.take().map(|codes| codes.quantizer) {
            *codes = self
                .encoded_by(quantizer)
                .inspect_err(|error| {
                    tracing::error!(%error, "reorder: a row has no code; searches use the vectors");
                })
                .ok();
        }
        Ok(Some(old_to_new))
    }

    /// The search of the graph by its codes, `width` wide, what it found ranked by the
    /// vectors.
    ///
    /// `None` when there are no codes, when they cannot be compared with the query, or
    /// when they may have hidden a nearer row ([`Self::may_miss`]).
    pub(super) fn search_by_codes(
        &self,
        query: &[f32],
        (cut, sure): (Cut, Sure),
        width: usize,
        admits: &impl Fn(NodeId) -> bool,
    ) -> Option<Admitted> {
        self.with_codes(query, |query, codes| {
            let found = self.search_layer_quantized(query, codes, width);
            let (walked, end) = (found.len(), found.last().map(|found| found.dist));
            let admitted = found.iter().copied().filter(|found| admits(found.node));
            let ranked = self.ranked_by_vectors((query, codes.query), admitted, cut);
            let may_miss = |end| self.may_miss(codes.query, end, &ranked.best, sure);
            if walked >= width && end.is_some_and(may_miss) {
                return None;
            }
            let reached = self.reached(query, &found, &ranked);
            let walked = (walked, width);
            Some(Admitted::settled(ranked.best, reached, cut, walked))
        })
    }

    /// What `search` makes of `query`, in the form of the stored vectors, and of the
    /// codes. `None` when there are no codes, or when they cannot be compared with it.
    // The codes are read-locked for the whole search: a fit or a reorder would
    // otherwise swap them in the middle of it.
    #[expect(clippy::significant_drop_tightening)]
    pub(super) fn with_codes<R>(
        &self,
        query: &[f32],
        search: impl FnOnce(&[f32], &Codes<'_, C>) -> Option<R>,
    ) -> Option<R> {
        let codes = self.codes.read();
        let encoded = codes.as_ref()?;
        // Stored cosine vectors are unit-norm (pre-normalized engine), so
        // the query must be prepared the same way for both the codec and the
        // exact re-rank: `prepare_query` is a zero-cost pass-through for
        // every other metric.
        let prepared = self.inner.prepare_query(query);
        let (quantizer, store) = (encoded.quantizer.as_ref(), &encoded.store);
        let codes = Codes {
            quantizer,
            store,
            query: &C::prepare(quantizer, store, query, &prepared)?,
        };
        search(&prepared, &codes)
    }
}
