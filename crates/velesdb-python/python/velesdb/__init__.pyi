"""VelesDB Python Bindings - Type Stubs.

High-performance vector database with native Python bindings.
"""

from typing import Any, Dict, Iterator, List, Optional, Tuple, TypedDict, Union, overload
import numpy as np

__version__: str

# Canonical enum name sets, single-sourced from velesdb-core's
# `DistanceMetric` / `StorageMode` variants. Immutable tuples of canonical
# lowercase names, in declaration order.
DISTANCE_METRICS: Tuple[str, ...]
STORAGE_MODES: Tuple[str, ...]
CONDITION_TYPES: Tuple[str, ...]


# Core contracts, each a call into velesdb-core.

def hash_id(value: str) -> int:
    """The canonical string -> u64 point id: ``velesdb_core::hash_id``,
    FNV-1a 64-bit over the UTF-8 bytes (full unsigned 64-bit range)."""
    ...

def metric_higher_is_better(metric: str) -> bool:
    """Whether a higher score is a closer match under ``metric``: ``True``
    for cosine, dot and Jaccard (similarities), ``False`` for Euclidean and
    Hamming (distances). Raises ``ValueError`` for an unknown metric."""
    ...

def metric_normalize(name: str) -> str:
    """Normalizes a metric name to its canonical form through core's alias
    table (``DistanceMetric::parse_alias``). Unknown names pass through
    unchanged — normalization is not validation."""
    ...

def validate_search_quality(mode: str) -> None:
    """Checks a search quality mode with core's parser, the one
    ``Collection.search_with_quality`` uses. Raises ``ValueError`` with
    core's message for a mode no search would accept."""
    ...

def score_range(metric: str) -> Optional[Tuple[float, float]]:
    """The ``(min, max)`` score range under ``metric``, or ``None`` when the
    metric is unbounded (e.g. dot product). Raises ``ValueError`` for an
    unknown metric."""
    ...

def hash_edge_id(source: int, target: int, label: str) -> int:
    """The canonical id an edge gets when none is given: the FNV-1a hash of
    ``(source, target, label)`` (``velesdb_core::hash_edge_id``)."""
    ...

# Payload key carrying a point's expiry epoch-seconds
# (``velesdb_core::collection::EXPIRES_AT_KEY``).
EXPIRES_AT_KEY: str
# VelesQL wire/grammar contract version (``velesdb_core::api_types``).
VELESQL_CONTRACT_VERSION: str


# ---------------------------------------------------------------------------
# Structural return types (TypedDict)
#
# These describe the shape of dict payloads returned by collection methods so
# that mypy / IDEs can reason about field access. They are runtime ``dict``
# objects; ``TypedDict`` only narrows the static surface.
# ---------------------------------------------------------------------------


class SearchResultDict(TypedDict, total=False):
    """Shape of a search result returned by VelesQL ``query`` and graph search.

    ``component_scores`` is the per-component breakdown (``vector_score``,
    ``bm25_score``, ...) core tagged the result with, absent when it tagged
    none. A VelesQL ``query`` row adds the multi-model fields: ``node_id``
    (the id), ``vector_score`` (the tagged component: every row a vector
    scored carries one — a ``NEAR``, filtered or not, a ``similarity()``
    threshold or ``ORDER BY similarity(field, $v)``, a hybrid; ``None`` on a
    row no vector scored, as a metadata or BM25-only row), ``graph_score``
    (the tagged component, ``None`` otherwise — no search tags one today),
    ``fused_score`` (the final score),
    ``bindings`` (the payload) and ``column_data`` (``None``).
    """

    id: int
    score: float
    payload: Optional[Dict[str, Any]]
    component_scores: Dict[str, float]
    node_id: int
    vector_score: Optional[float]
    graph_score: Optional[float]
    fused_score: float
    bindings: Optional[Dict[str, Any]]
    column_data: None


class GraphEdgeDict(TypedDict, total=False):
    """Shape of an edge dict returned by graph collection methods."""

    id: int
    source: int
    target: int
    label: str
    properties: Dict[str, Any]


class GraphNodeDict(TypedDict, total=False):
    """Shape of a node dict returned by traversal and lookup methods."""

    id: int
    payload: Dict[str, Any]


class TraversalResultDict(TypedDict, total=False):
    """Shape of a traversal step (BFS/DFS) returned by ``traverse_*`` methods.

    The keys mirror exactly what the PyO3 binding emits in
    ``crates/velesdb-python/src/graph.rs::traversal_to_dict``.
    """

    target_id: int
    """ID of the node reached at this traversal step."""
    path: List[int]
    """Node IDs visited from the source up to and including ``target_id``."""
    depth: int
    """Number of edges from the source to ``target_id`` (source = depth 0)."""


class FusionStrategy:
    """Strategy for fusing results from multiple vector searches.

    Example:
        >>> strategy = FusionStrategy.average()
        >>> strategy = FusionStrategy.rrf()
        >>> strategy = FusionStrategy.weighted(avg_weight=0.6, max_weight=0.3, hit_weight=0.1)
        >>> strategy = FusionStrategy.relative_score(0.7, 0.3)
    """

    @staticmethod
    def average() -> "FusionStrategy":
        """Create an Average fusion strategy."""
        ...

    @staticmethod
    def maximum() -> "FusionStrategy":
        """Create a Maximum fusion strategy."""
        ...

    @staticmethod
    def rrf(k: int = 60) -> "FusionStrategy":
        """Create a Reciprocal Rank Fusion (RRF) strategy.

        Args:
            k: Ranking constant (default: 60). Lower k gives more weight to top ranks.
        """
        ...

    @staticmethod
    @overload
    def weighted(
        avg_weight: float,
        max_weight: float,
        hit_weight: float,
    ) -> "FusionStrategy":
        """Create a Weighted fusion strategy.

        Args:
            avg_weight: Weight for average score (0.0-1.0)
            max_weight: Weight for maximum score (0.0-1.0)
            hit_weight: Weight for hit ratio (0.0-1.0)

        Raises:
            ValueError: If weights don't sum to 1.0 or are negative
        """
        ...

    @staticmethod
    @overload
    def weighted(weights: Dict[str, float]) -> "FusionStrategy":
        """Create a Weighted fusion strategy from a ``{"avg"/"max"/"hit": w}`` dict."""
        ...

    @staticmethod
    @overload
    def weighted(max_weight: float, hit_weight: float) -> "FusionStrategy":
        """Legacy two-argument form: ``avg_weight`` is derived from the remainder."""
        ...

    @staticmethod
    @overload
    def weighted(
        avg_weight: None = None,
        *,
        max_weight: float,
        hit_weight: float,
    ) -> "FusionStrategy":
        """Legacy keyword form: ``avg_weight`` is derived from the remainder."""
        ...

    @staticmethod
    def relative_score(dense_weight: float, sparse_weight: float) -> "FusionStrategy":
        """Create a Relative Score Fusion (RSF) strategy for hybrid dense+sparse search.

        Args:
            dense_weight: Weight for dense vector scores (0.0-1.0)
            sparse_weight: Weight for sparse scores (0.0-1.0)

        Raises:
            ValueError: If weights are invalid
        """
        ...

    @staticmethod
    def rsf(dense_weight: float = 0.5, sparse_weight: float = 0.5) -> "FusionStrategy":
        """Short alias for :meth:`relative_score` (``USING FUSION rsf`` in VelesQL)."""
        ...

    @staticmethod
    def weighted_rrf(weights: List[float], k: float = 60.0) -> "FusionStrategy":
        """Create a Weighted Reciprocal Rank Fusion strategy.

        Like ``rrf`` but with an explicit weight per query vector — for
        hybrid branches whose retrieval precision differs.
        score = Σᵢ weights[i] / (k + rank_i), 0-based ranks.

        Args:
            weights: One weight per query vector, in vector order
            k: Ranking constant (default: 60)

        Raises:
            ValueError: If a weight is negative/non-finite or k <= 0
        """
        ...

    @staticmethod
    def from_name(
        name: str,
        *,
        k: Optional[int] = None,
        avg_weight: Optional[float] = None,
        max_weight: Optional[float] = None,
        hit_weight: Optional[float] = None,
        dense_weight: Optional[float] = None,
        sparse_weight: Optional[float] = None,
        weights: Optional[List[float]] = None,
    ) -> "FusionStrategy":
        """Create the strategy a name stands for, through velesdb-core's grammar.

        Names: ``rrf``, ``weighted_rrf``, ``average`` (``avg``), ``maximum``
        (``max``), ``weighted``, ``relative_score`` (``rsf``),
        case-insensitive. A parameter left out takes core's default
        (k=60; 0.6/0.3/0.1; 0.5/0.5); a single ``relative_score`` weight
        implies the other. ``weighted_rrf`` requires ``weights`` — one per
        query vector; ``relative_score`` reads them too, in place of its
        dense and sparse weights (summing to 1.0).

        Raises:
            ValueError: If the name is unknown, weights are invalid, or a
                required parameter is missing
        """
        ...

    def fused_higher_is_better(self, metric: str) -> bool:
        """Whether a higher fused score is a closer match under ``metric``.

        The direction of the scores ``Collection.multi_query_search`` returns
        with this strategy, read from velesdb-core's
        ``FusionStrategy::fused_direction``: ``average``, ``maximum`` and
        ``weighted`` keep a distance metric's units (lower is closer under
        ``euclidean`` and ``hamming``); ``rrf`` and ``relative_score`` scores
        are higher-is-better under every metric.

        Raises:
            ValueError: If the metric is unknown
        """
        ...


class SearchOptions:
    """Options for a vector search request (v1.15+).

    Use with :py:meth:`Collection.search_request` as the canonical replacement
    for the deprecated multi-kwarg :py:meth:`Collection.search` signature.

    All fields are keyword-only.  At least one of ``vector`` or
    ``sparse_vector`` must be set before calling ``search_request``.

    Supports two equivalent construction styles:

    Keyword-constructor style::

        opts = SearchOptions(
            vector=my_embedding,
            k=20,
            filter={"condition": {"type": "eq", "field": "lang", "value": "en"}},
        )

    Fluent builder style (each ``with_*`` method returns ``self``)::

        opts = SearchOptions().with_vector(my_embedding).with_k(20)

    Attributes:
        vector: Dense query vector (list or numpy array).
        sparse_vector: Sparse query as dict[int, float] or scipy sparse.
        k: Max results to return (default: 10).
        filter: Metadata pre-filter dict. Shape: ``{"condition": <cond>}`` where
            ``<cond>`` is ``{"type": <op>, "field": ..., ...}``. Operators:
            ``eq``/``neq``/``gt``/``gte``/``lt``/``lte`` (``field``+``value``),
            ``in`` (``field``+``values``), ``contains`` (``field``+``value``),
            ``like``/``ilike`` (``field``+``pattern``),
            ``is_null``/``is_not_null`` (``field``),
            ``array_contains`` (``field``+``value``),
            ``array_contains_any``/``array_contains_all`` (``field``+``values``),
            ``geo_distance``/``geo_bbox`` (geospatial), and ``and``/``or``
            (``conditions``) / ``not`` (``condition``) for composition.
        sparse_index_name: Named sparse index to query.
        include_vectors: Include raw vectors in results (default: False).
        fusion: Optional :class:`FusionStrategy` applied to hybrid dense+sparse
            search (both ``vector`` and ``sparse_vector`` set). Defaults to
            RRF (k=60); ``search_request`` refuses it with ``ValueError`` on a
            dense-only or sparse-only search.
        principal: Optional caller identity forwarded to the read gate.
        tenant: Optional tenant hint forwarded to the read gate.
        ef_search: Optional HNSW ef override in [16, 4096] for a dense-only
            search; wins over ``quality``. ``search_request`` refuses it with
            ``ValueError`` when ``sparse_vector`` is set: core's sparse and
            hybrid searches take no ef. An int outside the range raises
            ``ValueError`` (a non-int ``TypeError``) as soon as it is given —
            here, to ``with_ef_search`` or by assignment — as
            ``search_with_ef`` raises it.
        quality: Optional search-quality profile for a dense-only search
            (``"fast"``, ``"balanced"``, ``"accurate"``, ``"perfect"``,
            ``"autotune"``, ``"custom:<ef>"``, ``"adaptive:<min>:<max>"``);
            refused with ``sparse_vector`` like ``ef_search``.

    Example:
        >>> cond = {"type": "eq", "field": "lang", "value": "en"}
        >>> opts = SearchOptions(vector=my_embedding, k=20, filter={"condition": cond})
        >>> results = collection.search_request(opts)
    """

    vector: Optional[Union[List[float], "np.ndarray"]]
    sparse_vector: Optional[Dict[int, float]]
    k: int
    filter: Optional[Dict[str, Any]]
    sparse_index_name: Optional[str]
    include_vectors: bool
    fusion: Optional["FusionStrategy"]
    principal: Optional[str]
    tenant: Optional[str]
    ef_search: Optional[int]
    quality: Optional[str]

    def __init__(
        self,
        vector: Optional[Union[List[float], "np.ndarray"]] = None,
        *,
        sparse_vector: Optional[Dict[int, float]] = None,
        k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        sparse_index_name: Optional[str] = None,
        include_vectors: bool = False,
        fusion: Optional["FusionStrategy"] = None,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
        ef_search: Optional[int] = None,
        quality: Optional[str] = None,
    ) -> None: ...
    def with_vector(
        self, vector: Optional[Union[List[float], "np.ndarray"]]
    ) -> "SearchOptions": ...
    def with_sparse_vector(
        self, sparse_vector: Optional[Dict[int, float]]
    ) -> "SearchOptions": ...
    def with_k(self, k: int) -> "SearchOptions": ...
    def with_filter(self, filter: Optional[Dict[str, Any]]) -> "SearchOptions": ...
    def with_sparse_index_name(self, name: Optional[str]) -> "SearchOptions": ...
    def with_include_vectors(self, include: bool) -> "SearchOptions": ...
    def with_fusion(self, fusion: Optional["FusionStrategy"]) -> "SearchOptions": ...
    def with_principal(self, principal: Optional[str]) -> "SearchOptions": ...
    def with_tenant(self, tenant: Optional[str]) -> "SearchOptions": ...
    def with_ef_search(self, ef_search: Optional[int]) -> "SearchOptions": ...
    def with_quality(self, quality: Optional[str]) -> "SearchOptions": ...


class Collection:
    """A collection of vectors in VelesDB.

    Collections store vectors with optional metadata payloads and support
    various search operations including similarity search, hybrid search,
    and multi-query fusion search.
    """

    @property
    def name(self) -> str:
        """Name of the collection."""
        ...

    def info(self) -> Dict[str, Any]:
        """Get collection configuration info.

        Returns:
            Dict with name, dimension, metric, storage_mode, point_count (a
            graph's every stored node), metadata_only, and auto_reindex keys.
        """
        ...

    def is_metadata_only(self) -> bool:
        """Check if this is a metadata-only collection."""
        ...

    def is_empty(self) -> bool:
        """Check if the collection is empty."""
        ...

    @property
    def dimension(self) -> int:
        """The vector dimension of this collection."""
        ...

    @property
    def metric(self) -> str:
        """The distance metric (e.g. 'cosine', 'euclidean', 'dot')."""
        ...

    @property
    def storage_mode(self) -> str:
        """The storage mode (e.g. 'full', 'sq8', 'binary')."""
        ...

    def __len__(self) -> int:
        """Return the number of points in the collection; for the view of a
        graph collection, its every stored node, with an embedding or not."""
        ...

    def __contains__(self, point_id: int) -> bool:
        """Membership test: ``id in collection``."""
        ...

    def __enter__(self) -> "Collection":
        """Context manager entry — returns ``self``."""
        ...

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> bool:
        """Context manager exit — calls :py:meth:`close` and propagates exceptions."""
        ...

    def close(self) -> None:
        """Graceful shutdown: full durability flush including ``vectors.idx``.

        Idempotent — safe to call multiple times.
        """
        ...

    @overload
    def upsert(self, points_or_id: List[Dict[str, Any]]) -> int:
        """Insert or update vectors in the collection.

        Each point dict must have 'id' (int) and 'vector' (list[float]) keys.
        Optional keys: 'payload' (dict), 'sparse_vector' (dict[int, float]).

        Args:
            points_or_id: List of point dicts

        Returns:
            Number of upserted points
        """
        ...

    @overload
    def upsert(
        self,
        points_or_id: int,
        vector: Union[List[float], "np.ndarray"],
        payload: Optional[Dict[str, Any]] = None,
    ) -> int:
        """Insert or update one point given as ``(id, vector, payload)``."""
        ...

    def create_index(self, field_name: str) -> None:
        """Create a secondary index on a payload field for faster filtered
        queries (e.g. ``collection.create_index("category")``)."""
        ...

    def upsert_metadata(self, points: List[Dict[str, Any]]) -> int:
        """Insert or update metadata-only points (no vectors).

        Each point dict must have 'id' (int) and 'payload' (dict) keys. On a
        vector collection, whose rows are its vectors, this replaces the
        payloads of points it stores, and raises ``ValueError`` (VELES-016)
        before writing anything when an id stores no vector.

        Args:
            points: List of point dicts

        Returns:
            Number of upserted points
        """
        ...

    def upsert_bulk(self, points: List[Dict[str, Any]]) -> int:
        """Bulk insert optimized for high-throughput import.

        Args:
            points: List of point dicts (same format as upsert)

        Returns:
            Number of inserted points
        """
        ...

    def upsert_bulk_numpy(
        self,
        vectors: "numpy.ndarray",
        ids: List[int],
        payloads: Optional[List[Optional[Dict[str, Any]]]] = None,
    ) -> int:
        """Bulk insert from numpy arrays for maximum throughput (zero-copy).

        The flat f32 buffer from the numpy array is passed directly to the
        core engine without per-row Vec<f32> allocation. For 100K vectors
        at 768D this saves ~293 MB of intermediate copies.

        A float32 array must be C-contiguous (row-major); if not, a
        ValueError is raised. A float64 array is converted to float32
        element by element, in any layout.

        Performance ranking, slowest first, by the copies each makes (no
        recorded run measures their rates)::

            upsert (list of dicts)
            upsert_bulk (list of dicts)
            upsert_bulk_numpy            <-- this method

        Best practices:
            * Pass float32 numpy arrays: float64 is accepted but converted
              first (a value past float32's range becomes infinite and is
              refused like NaN).
            * Use C-contiguous float32 arrays (the default;
              ``np.ascontiguousarray()`` to fix non-contiguous slices).
            * Chunk batches into 5 000-row sub-batches when ``n > 50 000`` to
              keep peak RSS bounded by ``~5 000 * dim * 4 bytes``.
            * For payload-heavy data, prefer :py:meth:`upsert_bulk_numpy_json`
              (pre-serialized payloads) over passing payload dicts here.

        See ``docs/guides/PYTHON_PERFORMANCE.md`` (Section 1, "Choose the
        right insert method") for the full comparison table and memory
        profile.

        Args:
            vectors: numpy.ndarray of shape (n, dimension), dtype float32
                (C-contiguous) or float64
            ids: list of int or numpy uint64 array (length n)
            payloads: Optional list of payload dicts (length n)

        Returns:
            Number of inserted points

        Raises:
            TypeError: If ``vectors`` is not a 2-D float32 or float64 array.
            ValueError: If the lengths disagree, a float32 array is not
                C-contiguous, or a value is NaN or infinite.
        """
        ...

    def upsert_bulk_numpy_json(
        self,
        vectors: "np.ndarray",
        ids: List[int],
        json_payloads: List[Optional[str]],
    ) -> int:
        """Bulk upsert with numpy vectors and JSON-encoded payloads.

        Accepts pre-serialised JSON strings instead of Python dicts to
        avoid the overhead of a Python→Rust dict conversion when the
        caller already has JSON available (e.g. from a database cursor
        or a streaming API response).

        Args:
            vectors: numpy.ndarray of shape (n, dimension), dtype float32,
                C-contiguous.
            ids: List of integer point IDs (length n).
            json_payloads: List of JSON strings — one per point, or None
                for points with no payload (length n).

        Returns:
            Number of inserted points.

        Raises:
            ValueError: If ids or json_payloads length != number of rows
                in vectors, if vectors is not C-contiguous, or if a
                JSON string is malformed.
        """
        ...

    def enable_streaming(self, config: Optional["StreamingIngestConfig"] = None) -> None:
        """Enable streaming ingestion on this collection.

        Must be called before :meth:`stream_insert`; calling it again
        goes on under the new settings, and keeps the points that wait.
        Closing the database, by letting go of it and of every collection
        object, writes them.

        Args:
            config: Optional :class:`StreamingIngestConfig`. Defaults to the
                engine defaults (buffer_size=10000, batch_size=128,
                flush_interval_ms=50).
        """
        ...

    def stream_insert(self, points: List[Dict[str, Any]]) -> int:
        """Insert points via the streaming ingestion channel.

        Points are buffered and merged asynchronously into the HNSW index.

        Args:
            points: List of point dicts (same format as upsert)

        Returns:
            Number of points successfully queued
        """
        ...

    def search(
        self,
        vector: Optional[Union[List[float], "np.ndarray"]] = None,
        top_k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        sparse_vector: Optional[Dict[int, float]] = None,
        sparse_index_name: Optional[str] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search for similar vectors (dense, sparse, or hybrid).

        The keyword shorthand over :py:meth:`search_request`; use that with a
        :py:class:`SearchOptions` for fusion and read-gate options.

        Modes:
        - Dense only: ``search(vector, top_k=10)``
        - Sparse only: ``search(sparse_vector={0: 1.5}, top_k=10)``
        - Hybrid: ``search(vector, sparse_vector={...}, top_k=10)``

        Hybrid (dense + sparse) fuses the two branches with RRF (k=60); this method exposes no fusion override, use ``search_request`` with ``SearchOptions(fusion=...)`` for weighted/RSF fusion.

        Args:
            vector: Dense query vector. Optional if sparse_vector is given.
            sparse_vector: Sparse query as dict[int, float]. Optional if vector is given.
            top_k: Number of results to return (default: 10).
            filter: Optional metadata filter dict.
            sparse_index_name: Named sparse index to query (default: unnamed index).

        Returns:
            List of dicts with id, score, and payload.
        """
        ...

    def search_request(self, opts: "SearchOptions") -> List[Dict[str, Any]]:
        """Search for similar vectors using a :py:class:`SearchOptions` builder (v1.15+).

        Takes every search parameter :py:meth:`search` takes, plus fusion,
        ``include_vectors`` and the read-gate ``principal`` / ``tenant``.

        Args:
            opts: A populated :py:class:`SearchOptions` instance.

        Returns:
            List of dicts with ``id``, ``score``, and ``payload`` keys.

        Raises:
            ValueError: If a knob does not apply to the path the options
                select: ``ef_search`` or ``quality`` with a ``sparse_vector``
                (they tune a dense-only search), or ``fusion`` without both
                ``vector`` and ``sparse_vector``.

        Example:
            >>> opts = SearchOptions(vector=my_embedding, k=20)
            >>> results = collection.search_request(opts)
        """
        ...

    def search_with_ef(
        self,
        vector: Union[List[float], "np.ndarray"],
        top_k: int = 10,
        ef_search: int = 128,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search with custom HNSW ef_search parameter.

        Raises:
            ValueError: if ef_search is outside [16, 4096], a negative int
                or one beyond 64 bits included.
            TypeError: if ef_search is not an int.
        """
        ...

    def search_ids(
        self,
        vector: Union[List[float], "np.ndarray"],
        top_k: int = 10,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search returning only IDs and scores.

        Note: this entry point returns no payload, so it cannot apply an
        observer scope filter; a scoped read fails closed. Use ``search`` /
        ``search_request`` when governance scoping may be in effect.
        """
        ...

    def search_with_filter(
        self,
        vector: Union[List[float], "np.ndarray"],
        top_k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search with metadata filtering."""
        ...

    def search_with_quality_and_filter(
        self,
        vector: Union[List[float], "np.ndarray"],
        top_k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        ef_search: Optional[int] = None,
        quality: Optional[str] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search with metadata filtering and an optional quality tuning.

        The filtered counterpart of ``search_with_ef`` /
        ``search_with_quality``. ``ef_search`` wins over ``quality`` when
        both are given (it maps to the ``custom:<ef>`` mode); passing
        neither runs the filtered search at the collection's configured
        quality.

        Args:
            vector: Query vector (list or numpy array).
            top_k: Number of results (default: 10).
            filter: Metadata filter dict (required).
            ef_search: Optional HNSW ``ef_search`` override in [16, 4096].
            quality: Optional quality mode string as
                ``search_with_quality`` takes.

        Raises:
            ValueError: if ``filter`` is missing or malformed, ``ef_search``
                is outside [16, 4096], or ``quality`` names no mode.
        """
        ...

    def text_search(
        self,
        query: str,
        top_k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Full-text search using BM25 ranking."""
        ...

    def hybrid_search(
        self,
        vector: Union[List[float], "np.ndarray"],
        query: str,
        top_k: int = 10,
        vector_weight: float = 0.5,
        filter: Optional[Dict[str, Any]] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
        rrf_k: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        """Hybrid search combining vector similarity and text search.

        Args:
            vector: Query embedding.
            query: Query text for the BM25 branch.
            top_k: Number of results (default: 10).
            vector_weight: Dense/text blend ``alpha`` (default: 0.5), clamped
                to 0..1.
            filter: Optional metadata filter dict.
            principal: Optional caller identity forwarded to the read gate.
            tenant: Optional tenant hint forwarded to the read gate.
            rrf_k: RRF fusion constant (default: None = core's 60).

        Raises:
            ValueError: If ``vector_weight`` is NaN or infinite.
        """
        ...

    def batch_search(
        self,
        queries: Union[
            List[Dict[str, Any]], List[Union[List[float], "np.ndarray"]], "np.ndarray"
        ],
        top_k: int = 10,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[List[Dict[str, Any]]]:
        """Batch search for multiple query vectors in parallel.

        Args:
            queries: Search dicts — each with ``"vector"`` and optionally
                ``"top_k"`` (or ``"topK"``) and ``"filter"`` — or bare query
                vectors (a list of vectors or a 2-D numpy array).
            top_k: Results per query for a bare vector, or for a dict that
                sets neither ``"top_k"`` nor ``"topK"`` (default: 10).
            principal: Optional caller identity forwarded to the read gate.
            tenant: Optional tenant hint forwarded to the read gate.

        Returns:
            One result list per query, in input order.
        """
        ...

    def multi_query_search(
        self,
        vectors: List[Union[List[float], "np.ndarray"]],
        top_k: int = 10,
        fusion: Optional["FusionStrategy"] = None,
        filter: Optional[Dict[str, Any]] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Multi-query search with result fusion.

        Args:
            vectors: List of query vectors.
            top_k: Number of results (default: 10).
            fusion: Optional FusionStrategy instance. Defaults to RRF.
            filter: Optional metadata filter dict.

        Returns:
            Fused search results as list of dicts.
        """
        ...

    def multi_query_search_ids(
        self,
        vectors: List[Union[List[float], "np.ndarray"]],
        top_k: int = 10,
        fusion: Optional[FusionStrategy] = None,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Multi-query search returning only IDs and fused scores.

        Note: returns no payload, so a scoped observer read fails closed.
        """
        ...

    def get(self, ids: List[int]) -> List[Optional[Dict[str, Any]]]:
        """Get points by their IDs.

        Args:
            ids: List of integer point IDs

        Returns:
            List of point dicts (or None for missing IDs), same order as input
        """
        ...

    def delete(self, ids: List[int]) -> None:
        """Delete points by their IDs.

        Args:
            ids: List of integer point IDs to delete
        """
        ...

    def flush(self) -> None:
        """Flush pending changes to disk."""
        ...

    def compact_storage(self) -> int:
        """Compact on-disk storage, reclaiming space left by deleted vectors.

        Returns:
            Number of bytes reclaimed.
        """
        ...

    def rebuild_index(self) -> int:
        """Rebuild (vacuum) the HNSW index, reclaiming space left by deleted
        or updated vectors (the REST ``POST /collections/{name}/index/rebuild``).

        Returns:
            Number of vectors the new index holds.
        """
        ...

    def reorder_for_locality(self) -> None:
        """Reorder the HNSW adjacency lists and vector storage for cache
        locality. No-op below 1000 vectors; recall is preserved. Best called
        after a bulk upsert, before serving queries."""
        ...

    def guard_rails(self) -> Dict[str, Any]:
        """The current query guardrail limits for this collection.

        Returns:
            Dict with keys ``max_depth``, ``max_cardinality``,
            ``memory_limit_bytes``, ``timeout_ms``, ``rate_limit_qps``,
            ``circuit_failure_threshold``, ``circuit_recovery_seconds``.
        """
        ...

    def detach_auto_reindex(self) -> bool:
        """Detach the auto-reindex manager attached to this collection.

        Returns:
            True if a manager was detached, False if none was attached.
        """
        ...

    def check_auto_reindex_divergence(self) -> Optional[Dict[str, Any]]:
        """Whether the attached auto-reindex manager considers the index
        diverged from its optimal parameters (read-only).

        Returns:
            Dict with keys ``should_reindex``, ``current_m``, ``optimal_m``,
            ``ratio`` (and ``reason`` when a reindex is recommended), or
            ``None`` when no auto-reindex manager is attached.
        """
        ...

    def flush_full(self) -> None:
        """Full durability flush including vectors.idx serialization.

        Use on graceful shutdown to avoid a full WAL replay on next startup.
        """
        ...

    def count(self) -> int:
        """Return number of points in the collection (a graph's every stored
        node)."""
        ...

    def all_ids(self) -> List[int]:
        """Get all point IDs in the collection."""
        ...

    def all_point_ids(self) -> List[int]:
        """All point IDs (the collection's rows, as ``all_ids``), ascending.

        Gated like ``all_ids``: raises if the observer denies the read or
        narrows it with a scope.
        """
        ...

    def has_secondary_index(self, field: str) -> bool:
        """Check if a secondary index exists on a payload field."""
        ...

    def drop_secondary_index(self, field: str) -> bool:
        """Drop a secondary index on a payload field.

        Returns:
            True if the index existed and was dropped
        """
        ...

    def indexes_memory_usage(self) -> int:
        """Estimated heap bytes of the secondary, property and range indexes
        (every index ``list_indexes`` lists; the HNSW graph is not counted)."""
        ...

    def apply_advanced_config(self, config: Dict[str, Any]) -> None:
        """Set ``pq_rescore_oversampling``, ``deferred_indexing`` and/or
        ``async_index_builder`` and persist them (absent key = unchanged,
        ``None`` = clear).

        A setting the collection does not run yet takes effect at once; a
        change to one it runs takes effect at the next open (see
        ``pending_reopen``).
        """
        ...

    def pending_reopen(self) -> List[str]:
        """Streaming settings persisted but not in force until the next open."""
        ...

    def analyze(self) -> Dict[str, Any]:
        """Analyze the collection and compute fresh statistics.

        Returns:
            Dict with row_count, deleted_count, total_size_bytes,
            column_stats, index_stats, etc.
        """
        ...

    def search_batch_parallel(
        self,
        vectors: List[Union[List[float], "np.ndarray"]],
        top_k: int = 10,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[List[Dict[str, Any]]]:
        """Parallel batch search for multiple query vectors.

        Args:
            vectors: List of query vectors
            top_k: Number of results per query (default: 10)

        Returns:
            List of result lists, one per query vector
        """
        ...

    def search_with_quality(
        self,
        vector: Union[List[float], "np.ndarray"],
        quality: str,
        top_k: int = 10,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Search with a named quality mode.

        Args:
            vector: Query vector (list or numpy array).
            quality: One of 'fast', 'balanced', 'accurate', 'perfect', 'autotune',
                     'custom:<ef>' (e.g. 'custom:256'), or 'adaptive:<min>:<max>'
                     (e.g. 'adaptive:32:512'), each ef in 16-4096.
            top_k: Number of results (default: 10).

        Returns:
            List of dicts with id, score, and payload.

        Raises:
            ValueError: If ``quality`` names no mode, or gives an ef outside
                16-4096.
        """
        ...

    # Index Management

    def create_property_index(self, label: str, property: str) -> None:
        """Create a property index for O(1) equality lookups on graph nodes."""
        ...

    def create_range_index(self, label: str, property: str) -> None:
        """Create a range index for O(log n) range queries on graph nodes."""
        ...

    def has_property_index(self, label: str, property: str) -> bool:
        """Check if a property index exists."""
        ...

    def has_range_index(self, label: str, property: str) -> bool:
        """Check if a range index exists."""
        ...

    def list_indexes(self) -> List[Dict[str, Any]]:
        """List all indexes on this collection."""
        ...

    def drop_index(self, label: str, property: str) -> bool:
        """Drop an index (either property or range).

        Returns:
            True if an index was dropped, False if no index existed
        """
        ...

    # VelesQL query methods

    def query(self, query_str: str, params: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
        """Execute a read-only VelesQL query against this collection.

        The statement reads this collection, whatever its ``FROM`` names:
        the top-level ``FROM`` and every ``UNION`` / ``INTERSECT`` /
        ``EXCEPT`` operand written with the same name (which stays usable as
        an alias, so ``other.price`` still resolves), a ``JOIN`` or scalar
        subquery on that same written name, ``SELECT EDGES``, a ``MATCH``
        (whatever a ``_collection`` key in ``params`` says) and the statement
        an ``EXPLAIN`` carries. A statement that reads any other collection
        (:meth:`ParsedStatement.read_collections`) — a ``JOIN``, a scalar
        subquery, an operand or a MATCH ``@collection`` naming it — is
        refused with ``VelesQLError``; run it through
        :meth:`Database.execute_query`. ``SHOW`` / ``DESCRIBE`` run as
        written. An aggregate
        (``COUNT``, ``SUM``, ``AVG``, ``MIN``, ``MAX``, or a ``GROUP BY``)
        returns its rows: one dict of its values without ``GROUP BY``, one
        per group with it.

        Raises:
            ValueError: If the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): a collection's query methods run reads only, since
                a write names its own target. Use ``Database.execute_query``.
        """
        ...

    def query_ids(self, velesql: str, params: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
        """Execute a read-only VelesQL query returning only IDs and scores.

        Raises:
            ValueError: If the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): a collection's query methods run reads only, since
                a write names its own target. Use ``Database.execute_query``.
        """
        ...

    def match_query(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
        vector: Optional[Union[List[float], "np.ndarray"]] = None,
        threshold: Optional[float] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a MATCH graph query.

        ``RETURN ... ORDER BY`` and a post-sort ``LIMIT`` are honored,
        ranking results identically to the SQL ``execute_query`` path.

        Args:
            query_str: VelesQL MATCH query (Cypher-like syntax)
            params: Query parameters
            vector: Optional query vector each row's node is scored against
            threshold: Optional score bound for ``vector``: a row scoring
                below it under a similarity metric (cosine, dot, jaccard), or
                above it under a distance metric (euclidean, hamming), is
                dropped. Omitted (the default), every scored row is kept.

        Raises:
            ValueError: If ``threshold`` is NaN or infinite, or given
                without ``vector`` (no row is scored).
        """
        ...

    def explain(
        self, query_str: str, params: Optional[Dict[str, Any]] = None
    ) -> Dict[str, Any]:
        """Return the execution plan of a read on this collection (EXPLAIN).

        The statement is retargeted onto this collection and planned by
        :meth:`Database.explain`, so the two return the same dict for the
        same retargeted statement: the plan is calibrated with this
        collection's indexed fields and statistics (a SELECT whose WHERE
        targets an indexed field shows an ``IndexLookup`` node) and goes
        through the same plan cache. ``params`` are accepted for parity with
        :meth:`Database.explain`; a plan binds none of them.

        Returns:
            Dict with keys ``tree``, ``estimated_cost_ms``,
            ``filter_strategy``, ``index_used``, ``cache_hit``,
            ``plan_reuse_count``.

        Raises:
            ValueError: For a statement this handle refuses (a write, a read
                of another collection) or a semantically invalid one.
        """
        ...

    def explain_analyze(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Execute a query with instrumentation and return plan with actual stats.

        Args:
            query_str: VelesQL query string.
            params: Optional query parameters.

        Returns:
            Dict with keys:
                - ``plan`` (dict): The execution plan.
                - ``actual_stats`` (dict or None): Execution statistics with
                  ``actual_rows``, ``actual_time_ms``, ``loops``,
                  ``nodes_visited``, ``edges_traversed``.
                - ``node_stats`` (list[dict] or None): Per-node **estimated**
                  statistics (heuristic, not measured) with ``node_label``,
                  ``actual_time_ms``, ``actual_rows``. Check ``estimated``
                  flag to distinguish heuristic values from future measured ones.

        Raises:
            ValueError: If the query does not parse or is invalid for this
                database, or if the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): EXPLAIN ANALYZE executes it, so it runs reads
                only, like ``query``. Use ``Database.execute_query``.
            PermissionError: If the database's observer refuses it.
            VelesDBError: If execution fails in the engine.
        """
        ...

    # --- Scroll cursor (issue #429) ---

    @overload
    def scroll(
        self,
        *,
        batch_size: Optional[int] = None,
        filter: Optional[Dict[str, Any]] = None,
        as_dataframe: bool = False,
        backend: str = "pandas",
    ) -> Iterator[List[Dict[str, Any]]]: ...

    @overload
    def scroll(
        self,
        *,
        batch_size: Optional[int] = None,
        filter: Optional[Dict[str, Any]] = None,
        as_dataframe: bool = True,
        backend: str = "pandas",
    ) -> Iterator[Any]: ...

    def scroll(
        self,
        *,
        batch_size: Optional[int] = None,
        filter: Optional[Dict[str, Any]] = None,
        as_dataframe: bool = False,
        backend: str = "pandas",
    ) -> Union[Iterator[List[Dict[str, Any]]], Iterator[Any]]:
        """Yield batches of points from the collection.

        Args:
            batch_size: Points per batch, at most the database's
                ``search.max_results`` (a larger page raises the ceiling's
                ``VELES-027``). Omitted: 100, or ``search.max_results`` when
                that is lower.
            filter: Optional payload filter dict.
            as_dataframe: If True, yield DataFrames instead of list[dict].
            backend: "pandas" or "polars" (default "pandas").

        Returns:
            Iterator of batches (list[dict] or DataFrame).

        Raises:
            ValueError: From the first batch, if batch_size is 0.
            ImportError: If as_dataframe=True and backend is not installed.
        """
        ...

    def scroll_batch(
        self,
        cursor: Optional[int] = None,
        batch_size: Optional[int] = None,
        filter: Optional[Dict[str, Any]] = None,
    ) -> Tuple[List[Dict[str, Any]], Optional[int]]:
        """Fetch one batch of points after ``cursor`` (stateless, O(1) seek).

        ``batch_size`` as for :meth:`scroll`: omitted, 100 rows, or the
        database's ``search.max_results`` when that is lower.

        Returns:
            ``(points, next_cursor)``: the batch and the cursor for the next
            call (the last point's ID). An empty batch (``next_cursor``
            ``None``) ends the walk.
        """
        ...

    # --- DataFrame methods (issue #429) ---

    def to_dataframe(
        self,
        results: List[Dict[str, Any]],
        *,
        backend: str = "pandas",
    ) -> Any:
        """Convert search results to a DataFrame.

        Args:
            results: List of search result dicts (id, score, payload).
            backend: "pandas" or "polars" (default "pandas").

        Returns:
            A pandas.DataFrame or polars.DataFrame.
        """
        ...

    def query_to_dataframe(
        self,
        results: List[Dict[str, Any]],
        *,
        backend: str = "pandas",
    ) -> Any:
        """Convert VelesQL query results to a DataFrame.

        Args:
            results: List of result dicts from Collection.query().
            backend: "pandas" or "polars" (default "pandas").

        Returns:
            A pandas.DataFrame or polars.DataFrame.
        """
        ...

    def upsert_from_dataframe(
        self,
        df: Any,
        *,
        backend: str = "pandas",
    ) -> int:
        """Upsert points from a DataFrame.

        Args:
            df: A pandas.DataFrame or polars.DataFrame with 'id',
                optional 'vector', and payload columns.
            backend: "pandas" or "polars" (default "pandas").

        Returns:
            Number of upserted points.

        Raises:
            ValueError: If required columns are missing or dimensions mismatch.
        """
        ...


class ScrollIterator:
    """Iterator returned by ``Collection.scroll()`` that yields batches of points.

    Each call to ``__next__`` fetches the next batch from the collection
    using a server-side cursor, releasing the GIL during the disk/mmap read.
    Iteration ends when there are no more points to return.

    This class is not instantiated directly — use ``Collection.scroll()``
    to obtain one.

    Example:
        >>> for batch in collection.scroll(batch_size=500):
        ...     for point in batch:
        ...         print(point["id"], point["payload"])
    """

    def __iter__(self) -> "ScrollIterator":
        """Return self (this iterator is its own iterator)."""
        ...

    def __next__(self) -> Union[List[Dict[str, Any]], Any]:
        """Return the next batch of points.

        Returns:
            A list of point dicts when ``as_dataframe=False`` (the default),
            or a ``pandas.DataFrame`` / ``polars.DataFrame`` when
            ``as_dataframe=True``.

        Raises:
            StopIteration: When all points have been yielded.
            RuntimeError: If an error occurs reading the next batch from disk.
        """
        ...


class Database:
    """VelesDB Database - the main entry point for interacting with VelesDB.

    Example:
        >>> db = Database("./my_database")
        >>> collection = db.get_or_create_collection("vectors", dimension=1536)
        >>> collection.upsert([{"id": 1, "vector": [0.1, 0.2], "payload": {"text": "hello"}}])
    """

    def __init__(
        self,
        path: str,
        config: Optional["VelesConfigOptions"] = None,
        observer: Optional[Any] = None,
        observer_strict: bool = False,
    ) -> None:
        """Open or create a VelesDB database at the specified path.

        Args:
            path: Directory path for database storage
            config: Optional typed configuration (limits, etc.) applied at
                open time.
            observer: Optional callable invoked on engine events as
                ``observer(event, **fields)``. Events: ``collection_created``,
                ``collection_deleted``, ``upsert`` / ``delete`` (fields
                ``collection``, ``point_count``; fired after every completed
                write or point delete, SDK or VelesQL), ``query``, the read-path veto ``query_request``
                (``None``/``True`` allow, ``False``/str deny, ``{"filter": ...}``
                allow-with-scope), and the VelesQL vetoes ``ddl_request`` /
                ``dml_mutation_request`` (``None``/``True`` allow, ``False``/str
                deny with a reason).
            observer_strict: Fail-closed policy for callback errors on veto
                events (default False = fail-open). Explicit decisions are
                unaffected.
        """
        ...

    def create_collection(
        self,
        name: str,
        dimension: Optional[int] = None,
        metric: str = "cosine",
        storage_mode: str = "full",
        hnsw: Optional["HnswOptions"] = None,
        auto_reindex: Optional["AutoReindexOptions"] = None,
    ) -> Collection:
        """Create a new vector collection.

        Args:
            name: Collection name
            dimension: Vector dimension (e.g. 768 for BERT). Pass ``None``
                (default) to auto-detect from the first ``upsert()`` call —
                no need to know the dimension upfront.
            metric: Distance metric ("cosine", "euclidean", "dot", "hamming", "jaccard")
            storage_mode: "full", "sq8", "binary", "pq", or "rabitq"
            hnsw: Optional typed HNSW parameters (replaces the legacy
                `m` / `ef_construction` / `expected_vectors` kwargs)
            auto_reindex: Optional auto-reindex policy, attached to the
                returned collection; persisted in the collection config
                (schema v2) and restored automatically on open

        Returns:
            The created Collection (or a deferred Collection when dimension=None
            that materialises on the first upsert).

        Raises:
            CollectionExistsError: If the collection already exists.
            ValueError: If the name or a parameter is invalid.
            VelesDBError: If the engine fails to create it.
        """
        ...

    def get_collection(self, name: str) -> Optional[Collection]:
        """Get an existing collection by name.

        Args:
            name: Collection name

        Returns:
            Collection if found, None otherwise
        """
        ...

    def get_or_create_collection(
        self,
        name: str,
        dimension: Optional[int] = None,
        metric: str = "cosine",
        storage_mode: str = "full",
        hnsw: Optional["HnswOptions"] = None,
        auto_reindex: Optional["AutoReindexOptions"] = None,
    ) -> Collection:
        """Get an existing collection or create a new one.

        Args:
            name: Collection name
            dimension: Vector dimension. Pass ``None`` (default) to
                auto-detect from the first ``upsert()`` call when creating,
                or to skip dimension validation when opening an existing one.
            metric: Distance metric (used only if creating)
            storage_mode: Storage mode (used only if creating)
            hnsw: Optional typed HNSW parameters (used only if creating)
            auto_reindex: Optional auto-reindex policy (used only if creating)

        Returns:
            The Collection (existing or newly created)
        """
        ...

    def list_collections(self) -> List[str]:
        """List all collection names.

        Returns:
            List of collection names
        """
        ...

    def get_collections(self) -> List[str]:
        """Compatibility alias for :meth:`list_collections`."""
        ...

    def delete_collection(self, name: str) -> None:
        """Delete a collection.

        Args:
            name: Collection name to delete
        """
        ...

    def create_metadata_collection(self, name: str) -> Collection:
        """Create a metadata-only collection (no vectors, no HNSW index).

        Args:
            name: Collection name

        Returns:
            Collection instance
        """
        ...

    def create_graph_collection(
        self,
        name: str,
        dimension: Optional[int] = None,
        metric: str = "cosine",
        schema: Optional["PyGraphSchema"] = None,
    ) -> "GraphCollection":
        """Create a new persistent graph collection.

        Args:
            name: Collection name
            dimension: Optional vector dimension for node embeddings
            metric: Distance metric
            schema: Optional GraphSchema (default: schemaless)

        Returns:
            GraphCollection instance
        """
        ...

    def get_graph_collection(self, name: str) -> Optional["GraphCollection"]:
        """Get an existing graph collection by name.

        Returns:
            GraphCollection instance or None if not found
        """
        ...

    def execute_query(
        self,
        sql: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a VelesQL query string (SELECT, DDL, DML).

        Supported statements include SELECT, CREATE/DROP COLLECTION,
        CREATE/DROP INDEX, INSERT/DELETE (rows and edges), and
        ``ALTER COLLECTION <name> SET (auto_reindex = true|false)``
        (see :meth:`set_auto_reindex` for a typed helper).

        Hybrid fusion note:
            Typed hybrid dense+sparse search (``search_request`` with both
            ``vector`` and ``sparse_vector``) uses Reciprocal Rank Fusion
            (RRF, k=60) by default. Pass a :class:`FusionStrategy` via
            ``SearchOptions(fusion=...)`` / ``with_fusion(...)``, or run raw
            VelesQL with a ``USING FUSION(...)`` clause here, to select another
            strategy.

        Args:
            sql: VelesQL query string.
            params: Optional parameter bindings (bare names, e.g., {"v": [0.1, 0.2]} for the ``$v`` placeholder).

        Returns:
            List of result dicts for SELECT queries, empty list for DDL/DML.
            An aggregate (``COUNT``, ``SUM``, ``AVG``, ``MIN``, ``MAX``, or a
            ``GROUP BY``) returns its rows: one dict of its values without
            ``GROUP BY`` (``[{"count": 3}]``), one per group with it.
        """
        ...

    def set_auto_reindex(self, name: str, enabled: bool) -> None:
        """Toggle automatic re-indexing on a collection at runtime.

        Routes a validated ``ALTER COLLECTION <name> SET (auto_reindex = …)``
        statement through the VelesQL DDL executor and persists the change.

        Args:
            name: Collection name.
            enabled: True to enable auto-reindex, False to disable it.

        Raises:
            ValueError: If the collection name fails to parse.
            CollectionNotFoundError: If the collection does not exist.
            VelesDBError: If the engine fails to apply the change.
        """
        ...

    def train_pq(
        self,
        collection_name: str,
        m: int = 8,
        k: int = 256,
        opq: bool = False,
    ) -> str:
        """Train product quantization on a collection.

        Args:
            collection_name: Name of the collection to train on
            m: Number of subspaces (default: 8)
            k: Number of centroids per subspace (default: 256)
            opq: Whether to use Optimized PQ (default: False)

        Returns:
            Status message from the training operation

        Raises:
            RuntimeError: If training fails
            ValueError: If collection_name contains invalid characters
        """
        ...

    def agent_memory(
        self,
        dimension: Optional[int] = None,
        snapshot_dir: Optional[str] = None,
        max_snapshots: int = 10,
    ) -> "AgentMemory":
        """Create an AgentMemory instance for AI agent workflows.

        Args:
            dimension: Embedding dimension (default: 384)
            snapshot_dir: Optional directory to enable versioned snapshots
            max_snapshots: Number of snapshots to retain (default: 10)

        Returns:
            AgentMemory instance with semantic, episodic, and procedural subsystems
        """
        ...

    def collection_diagnostics(self, name: str) -> Dict[str, Any]:
        """Get diagnostic information for a collection.

        Args:
            name: Collection name

        Returns:
            Dict with has_vectors, search_ready, dimension_configured,
            point_count, index_health ("healthy" | "empty" |
            "needs_rebuild"), and index_health_detail keys

        Raises:
            CollectionNotFoundError: If the collection does not exist.
        """
        ...

    def update_guardrails(self, limits: Dict[str, Any]) -> None:
        """Replace query guardrail limits for every collection in this database.

        This is a full replacement, not a partial patch: the dict must
        contain all guardrail fields (``max_depth``, ``max_cardinality``,
        ``memory_limit_bytes``, ``timeout_ms``, ``rate_limit_qps``,
        ``circuit_failure_threshold``, ``circuit_recovery_seconds``).

        Args:
            limits: Complete guardrail dict

        Raises:
            ValueError: If a field is missing, unknown, or invalid
        """
        ...

    def plan_cache_stats(self) -> Dict[str, Any]:
        """Get plan cache statistics.

        Returns:
            Dict with l1_size, l2_size, l1_hits, l2_hits, misses, hits, hit_rate keys
        """
        ...

    def clear_plan_cache(self) -> None:
        """Clear all cached query plans."""
        ...

    def analyze_collection(self, name: str) -> Dict[str, Any]:
        """Analyze a collection, computing and persisting statistics.

        Args:
            name: Collection name to analyze

        Returns:
            Dict with keys:
                - ``total_points`` (int): Total number of points including deleted.
                - ``row_count`` (int): Number of active (non-deleted) rows.
                - ``deleted_count`` (int): Number of soft-deleted points.
                - ``avg_row_size_bytes`` (int): Average row size in bytes.
                - ``payload_size_bytes`` (int): Total payload storage size.
                - ``column_stats`` (dict): Mapping of column names to per-column
                  stat dicts. Each per-column dict may include:
                  ``histogram_buckets`` (int or None) — number of histogram
                  buckets if a histogram was built, and ``histogram_stale``
                  (bool or None) — whether the histogram is stale.

        Raises:
            CollectionNotFoundError: If the collection does not exist.
            VelesDBError: If the analysis fails in the engine.
        """
        ...

    def get_collection_stats(self, name: str) -> Optional[Dict[str, Any]]:
        """Get cached collection statistics (or None if never analyzed).

        Args:
            name: Collection name

        Returns:
            Dict with same structure as ``analyze_collection()`` return value,
            including top-level keys ``total_points``, ``row_count``,
            ``deleted_count``, ``avg_row_size_bytes``, ``payload_size_bytes``,
            ``column_stats``. Per-column stats may include
            ``histogram_buckets`` (int or None) and ``histogram_stale``
            (bool or None). Returns None if the collection has never been
            analyzed.
        """
        ...

    @property
    def data_dir(self) -> str:
        """The database directory path on disk."""
        ...

    def schema_version(self) -> int:
        """Schema version of the on-disk database format."""
        ...

    def flush_all(self) -> int:
        """Flush every collection (vector, graph, metadata) to disk.

        Returns:
            Number of collections whose flush failed (0 = all durable).
        """
        ...

    def guardrail_limits(self) -> Dict[str, Any]:
        """The live query guardrail limits of the whole database (the last
        value ``update_guardrails`` applied, or the defaults).

        Returns:
            Dict with keys ``max_depth``, ``max_cardinality``,
            ``memory_limit_bytes``, ``timeout_ms``, ``rate_limit_qps``,
            ``circuit_failure_threshold``, ``circuit_recovery_seconds``.
        """
        ...

    def explain(self, sql: str, params: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        """Explain a VelesQL statement at database scope (plan only, no
        execution), through the same gate and plan cache as ``execute_query``.

        :meth:`Collection.explain` is this method on the statement retargeted
        onto its collection: both resolve a JOIN's other side and a MATCH's
        ``@collection`` from the database registry, and both plans carry the
        cache fields. A write, ``SHOW`` or ``DESCRIBE`` is refused (it has no
        read plan), and so is a read naming a collection that does not exist
        anywhere in it, a subquery included (``VELES-002``).

        Returns:
            Dict with keys ``tree``, ``estimated_cost_ms``,
            ``filter_strategy``, ``index_used``, ``cache_hit``,
            ``plan_reuse_count``.
        """
        ...

    def explain_analyze(self, sql: str, params: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        """Explain a VelesQL statement at database scope WITH execution
        (EXPLAIN ANALYZE): it runs the statement, through the read gate.

        Returns:
            Dict with keys ``plan``, ``actual_stats``, ``node_stats``,
            ``cost_factors``, ``calibration_source``.
        """
        ...

    def train_quantizer(
        self,
        collection_name: str,
        quantizer: str = "pq",
        m: int = 8,
        k: int = 256,
        force: bool = False,
        sample_limit: Optional[int] = None,
    ) -> str:
        """Train a quantizer on a collection (typed counterpart of
        ``TRAIN QUANTIZER ON <c> WITH (...)``).

        Args:
            collection_name: Name of the collection to train on.
            quantizer: ``"pq"`` (default), ``"opq"``, ``"rabitq"`` or ``"sq8"``.
            m: Number of subspaces for pq/opq (dimension must be divisible by m).
            k: Number of centroids per subspace for pq/opq.
            force: Retrain even if a quantizer is already installed.
            sample_limit: Cap on the number of vectors used for training.

        Returns:
            Status message from the training operation.
        """
        ...


# =============================================================================
# VelesDB Errors
# =============================================================================

class VelesDBError(Exception):
    """Base class for all VelesDB-specific exceptions."""
    ...


class DimensionMismatchError(VelesDBError):
    """Raised when a vector's dimension does not match the collection."""
    ...


class CollectionNotFoundError(VelesDBError):
    """Raised when the named collection does not exist."""
    ...


class CollectionExistsError(VelesDBError):
    """Raised when creating a collection whose name already exists."""
    ...


class EdgeExistsError(VelesDBError):
    """Raised when adding a graph edge whose ID already exists."""
    ...


class DatabaseLockedError(VelesDBError):
    """Raised when the database is already locked by another handle or process."""
    ...


class CollectionDroppedError(VelesDBError):
    """Raised on a write through a collection handle whose collection was
    deleted (or deleted and created again) since the handle was got
    (``[VELES-040]``): nothing was written; get the collection again."""
    ...


# =============================================================================
# VelesQL Classes
# =============================================================================

class VelesQLSyntaxError(Exception):
    """Raised when VelesQL parsing fails due to syntax error."""
    ...


class VelesQLParameterError(ValueError):
    """Raised when a ``$name`` parameter is unbound, or bound to a value its
    position cannot take (``[VELES-038]``).

    A ``ValueError``, as every other query error, so ``except ValueError``
    still catches it; a malformed statement raises a plain ``ValueError``
    (``[VELES-010]``), never this class.
    """
    ...


class ParsedStatement:
    """Parsed VelesQL statement with helper inspectors."""

    collection_name: Optional[str]
    table_alias: Optional[str]
    """Alias of the FROM collection, never a JOIN's; ``None`` when the FROM
    collection is unaliased (``FROM docs JOIN tags t`` gives ``None``)."""
    table_aliases: List[str]
    """The FROM alias, if present, followed by each declared JOIN alias.
    ``FROM docs d JOIN tags d`` gives ``["d", "d"]``."""
    columns: List[str]
    limit: Optional[int]
    offset: Optional[int]
    group_by: List[str]
    order_by: List[Tuple[str, str]]

    def is_valid(self) -> bool: ...
    def is_select(self) -> bool: ...
    def is_match(self) -> bool: ...
    def has_where_clause(self) -> bool: ...
    def has_vector_search(self) -> bool: ...
    def has_order_by(self) -> bool: ...
    def has_group_by(self) -> bool: ...
    def is_aggregation(self) -> bool:
        """Whether the statement is an aggregation (aggregate functions or
        ``GROUP BY``; a vector ``GROUP BY`` over ``NEAR`` is not): the
        engine's verdict ``Database.execute_query`` refuses one by."""
        ...
    def has_distinct(self) -> bool: ...
    def has_joins(self) -> bool: ...
    def has_fusion(self) -> bool: ...
    def has_having(self) -> bool: ...
    def is_ddl(self) -> bool: ...
    def is_dml(self) -> bool:
        """Whether the statement is a DML write; ``SELECT EDGES`` reads."""
        ...
    def is_select_edges(self) -> bool:
        """Whether the statement is ``SELECT EDGES``, a read."""
        ...
    def is_delete(self) -> bool: ...
    def is_insert_edge(self) -> bool: ...
    def read_collections(self) -> List[str]:
        """Every collection the statement reads rows from, on the engine's
        own parse: ``FROM``, compound operands, ``JOIN`` tables, scalar
        subqueries in any clause, MATCH ``@collection`` annotations,
        ``SELECT EDGES``, ``DESCRIBE``, and the target of an ``UPDATE``, a
        ``DELETE`` or a ``DELETE EDGE``, which selects what it writes; in
        order of first appearance, each once."""
        ...
    @property
    def join_count(self) -> int: ...


class VelesQL:
    """VelesQL parser entrypoint."""

    def __init__(self) -> None: ...
    @staticmethod
    def parse(query: str) -> ParsedStatement: ...
    @staticmethod
    def is_valid(query: str) -> bool: ...


# =============================================================================
# Graph Classes
# =============================================================================

class StreamingConfig:
    """Configuration for streaming BFS/DFS traversal.

    Args:
        max_depth: Maximum traversal depth (default: core's
            ``DEFAULT_MAX_DEPTH``, 3)
        max_visited: The result cap when ``limit`` is unset (default: 10000).
            For ``traverse_bfs_streaming`` it is also the size of the visited
            set core tracks before it deduplicates on its parent map alone;
            it bounds no memory.
        relationship_types: Optional filter by relationship types
        limit: Result cap (default: None = ``max_visited``)
        deadline_ms: Wall-clock budget in milliseconds; when it expires the
            partial result accumulated so far is returned (default: None)
    """

    max_depth: int
    max_visited: int
    relationship_types: Optional[List[str]]
    limit: Optional[int]
    deadline_ms: Optional[int]

    def __init__(
        self,
        max_depth: Optional[int] = None,
        max_visited: int = 10000,
        relationship_types: Optional[List[str]] = None,
        limit: Optional[int] = None,
        deadline_ms: Optional[int] = None,
    ) -> None: ...


class TraversalResult:
    """Result of a BFS/DFS traversal step.

    Attributes:
        depth: Current depth in the traversal
        source: Node the step leaves from (in every direction)
        target: Node the step reaches
        label: Edge label
        edge_id: Edge ID
        path: Edge-ID path from the start node to this target (empty for the
            start node itself)
    """

    depth: int
    source: int
    target: int
    label: str
    edge_id: int
    path: List[int]


class StreamingIngestConfig:
    """Configuration for streaming ingestion (``Collection.enable_streaming``)."""

    buffer_size: int
    batch_size: int
    flush_interval_ms: int

    def __init__(
        self,
        buffer_size: int = 10000,
        batch_size: int = 128,
        flush_interval_ms: int = 50,
    ) -> None: ...


class GraphStore:
    """In-memory graph store for knowledge graph operations."""

    def __init__(self) -> None: ...

    @overload
    def add_edge(self, edge: Dict[str, Any]) -> None:
        """Add an edge.

        Args:
            edge: Dict with keys: id (int), source (int), target (int),
                  label (str), properties (dict, optional)
        """
        ...

    @overload
    def add_edge(
        self,
        edge_id: int,
        /,
        *,
        source: int,
        target: int,
        label: str = "RELATED_TO",
        properties: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Add an edge using the explicit-id legacy shape."""
        ...

    @overload
    def add_edge(
        self,
        source: int,
        /,
        target: int,
        label: str = "RELATED_TO",
        weight: Any = None,
        *,
        id: int,
        properties: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Add edge ``id`` from ``source`` to ``target``: the positional is the source."""
        ...

    @overload
    def add_edge(
        self,
        source: int,
        /,
        target: int,
        label: str = "RELATED_TO",
        weight: Any = None,
    ) -> None:
        """Add an edge using the legacy no-id positional shape."""
        ...

    def get_edges_by_label(self, label: str) -> List[GraphEdgeDict]: ...
    def get_outgoing(self, node_id: int) -> List[GraphEdgeDict]: ...
    def get_outgoing_edges(self, node_id: int) -> List[GraphEdgeDict]: ...
    def get_incoming(self, node_id: int) -> List[GraphEdgeDict]: ...
    def get_incoming_edges(self, node_id: int) -> List[GraphEdgeDict]: ...
    def get_outgoing_by_label(self, node_id: int, label: str) -> List[GraphEdgeDict]: ...

    def traverse_bfs_streaming(
        self,
        source: int,
        config: Optional[StreamingConfig] = None,
        *,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        relationship_types: Optional[List[str]] = None,
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResult]:
        """Run a forward BFS from ``source``.

        Same calling form as :meth:`traverse_bfs`: a ``StreamingConfig``, or
        the keyword options.
        """
        ...

    def get_incoming_by_label(self, node_id: int, label: str) -> List[GraphEdgeDict]: ...
    def get_edge(self, edge_id: int) -> Optional[GraphEdgeDict]:
        """The edge with this ID, or ``None``."""
        ...
    def all_edges(self) -> List[GraphEdgeDict]: ...
    def in_degree(self, node_id: int) -> int:
        """Number of incoming edges to ``node_id``, in O(1)."""
        ...
    def out_degree(self, node_id: int) -> int:
        """Number of outgoing edges from ``node_id``, in O(1)."""
        ...

    def traverse_bfs(
        self,
        source: int,
        config: Optional[StreamingConfig] = None,
        *,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        relationship_types: Optional[List[str]] = None,
        direction: str = "forward",
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResult]:
        """Run a BFS traversal from ``source``.

        The three traversals share one calling form: pass a
        ``StreamingConfig`` as ``config``, or the keyword options
        ``max_depth``, ``limit``, ``relationship_types`` and ``timeout_ms``
        (an option left out takes ``StreamingConfig``'s default: depth 3,
        10000 results). Passing both raises ``TypeError``.

        ``direction`` is ``"forward"`` (outgoing edges, default),
        ``"reverse"`` (incoming) or ``"both"``; ``timeout_ms`` is a
        wall-clock budget after which the partial result is returned.
        """
        ...

    def traverse_dfs(
        self,
        source: int,
        config: Optional[StreamingConfig] = None,
        *,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        relationship_types: Optional[List[str]] = None,
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResult]:
        """Run core's DFS from ``source``, in :meth:`traverse_bfs`'s calling form.

        One result per node reached, in depth-first order, describing the
        edge that reached it; ``limit`` caps the results, as for
        :meth:`traverse_bfs`, but not what is read: the ``max_depth``
        neighbourhood is, unless ``timeout_ms`` ends it first.
        """
        ...

    def remove_edge(self, edge_id: int) -> None: ...
    def remove_node_edges(self, node_id: int) -> int:
        """Remove every edge touching ``node_id`` (both directions).

        Returns:
            Number of edges removed.
        """
        ...
    def edge_count(self) -> int: ...
    def has_edge(self, edge_id: int) -> bool: ...


class PyGraphSchema:
    """Schema definition for a graph collection.

    A schema controls whether arbitrary node/edge labels are accepted
    (``schemaless``) or restricted to a predefined set (``strict``). Use the
    static constructors :py:meth:`schemaless` or :py:meth:`strict` rather
    than instantiating directly.

    Example:
        >>> schema = GraphSchema.schemaless()
        >>> schema.is_schemaless
        True
    """

    @staticmethod
    def schemaless() -> "PyGraphSchema":
        """Create a schemaless graph schema that accepts any node/edge types."""
        ...

    @staticmethod
    def strict() -> "PyGraphSchema":
        """Create a strict graph schema (only predefined types allowed)."""
        ...

    @property
    def is_schemaless(self) -> bool:
        """True if the schema accepts any node/edge types."""
        ...

    @property
    def node_types(self) -> List[Dict[str, Any]]:
        """The declared node types, as
        ``{"name": str, "properties": {name: value_type}}`` dicts."""
        ...

    @property
    def edge_types(self) -> List[Dict[str, Any]]:
        """The declared edge types, as ``{"name": str, "from_type": str,
        "to_type": str, "properties": {...}}`` dicts."""
        ...

    def with_node_type(
        self, name: str, properties: Optional[Dict[str, str]] = None
    ) -> "PyGraphSchema":
        """Declare a node type on a strict schema (returns a new schema).

        Args:
            name: Node type name (used in the ``_labels`` payload field).
            properties: Optional mapping of property name to value type
                (``"string"``, ``"integer"``, ``"float"``, ``"boolean"``,
                ``"vector"``).
        """
        ...

    def with_edge_type(
        self,
        name: str,
        from_type: str,
        to_type: str,
        properties: Optional[Dict[str, str]] = None,
    ) -> "PyGraphSchema":
        """Declare an edge type on a strict schema (returns a new schema).

        Args:
            name: Edge type (label) name, e.g. ``"KNOWS"``.
            from_type: Node type of the source endpoint.
            to_type: Node type of the target endpoint.
            properties: Optional mapping of property name to value type.
        """
        ...

    def __repr__(self) -> str: ...


class _GraphCollectionMembers:
    """Stub-only base: the members :class:`PyGraphCollection` and the
    :class:`GraphCollection` facade expose with the same signature. It does
    not exist at runtime; a member whose signature differs between the two
    is declared on each class instead."""

    @property
    def name(self) -> str:
        """The collection name."""
        ...

    @property
    def schema(self) -> "PyGraphSchema":
        """The graph schema configuration."""
        ...

    @property
    def has_embeddings(self) -> bool:
        """Whether this collection has node embeddings enabled."""
        ...

    def add_edges_batch(self, edges: List[Dict[str, Any]]) -> int:
        """Add multiple edges in batch (faster than add_edge in a loop).

        Args:
            edges: List of edge dicts (same format as add_edge); every
                endpoint must already be stored as a node

        Returns:
            Number of edges successfully added
        """
        ...

    def get_edges(self, label: Optional[str] = None) -> List[GraphEdgeDict]:
        """Get edges, optionally filtered by label."""
        ...

    def get_outgoing(self, node_id: int) -> List[GraphEdgeDict]:
        """Get outgoing edges from a node."""
        ...

    def get_outgoing_edges(self, node_id: int) -> List[GraphEdgeDict]:
        """Compatibility alias for :meth:`get_outgoing`."""
        ...

    def get_incoming(self, node_id: int) -> List[GraphEdgeDict]:
        """Get incoming edges to a node."""
        ...

    def get_incoming_edges(self, node_id: int) -> List[GraphEdgeDict]:
        """Compatibility alias for :meth:`get_incoming`."""
        ...

    def get_edge(self, edge_id: int) -> Optional[GraphEdgeDict]:
        """The edge with this ID (id, source, target, label, properties), or
        ``None``."""
        ...

    def get_outgoing_bounded(self, node_id: int, cap: int) -> Dict[str, Any]:
        """At most ``cap`` outgoing edges plus the true out-degree, in
        O(cap) even for super-nodes.

        Returns:
            Dict with keys ``edges`` (list of edge dicts) and ``total`` (int).
        """
        ...

    def get_incoming_bounded(self, node_id: int, cap: int) -> Dict[str, Any]:
        """At most ``cap`` incoming edges plus the true in-degree, in
        O(cap) even for super-nodes.

        Returns:
            Dict with keys ``edges`` (list of edge dicts) and ``total`` (int).
        """
        ...

    def edge_count(self) -> int:
        """Returns the total number of edges."""
        ...

    def node_degree(self, node_id: int) -> Tuple[int, int]:
        """Returns (in_degree, out_degree) for a node."""
        ...

    def upsert_node_payload(self, node_id: int, payload: Dict[str, Any]) -> None:
        """Upsert the payload (properties) for a node.

        Renamed from `store_node_payload` in v1.13 to match the Rust core
        API and the rest of the Python surface (which uses `upsert`
        everywhere).
        """
        ...

    def upsert_node_payloads(self, entries: List[Dict[str, Any]]) -> None:
        """Batch node-payload upsert under one WAL barrier; the whole batch
        is validated before anything is written, so a rejected batch commits
        nothing.

        Args:
            entries: List of dicts with keys ``id`` (int) and ``payload`` (dict).
        """
        ...

    def upsert_node(
        self,
        node_id: int,
        payload: Dict[str, Any],
        vector: Optional[List[float]] = None,
    ) -> None:
        """Upsert a node's payload, optionally with an embedding vector."""
        ...

    def get_node_payload(self, node_id: int) -> Optional[Dict[str, Any]]:
        """Retrieve payload for a node."""
        ...

    def all_node_ids(self) -> List[int]:
        """Get the IDs of every stored node: an embedding, a payload or both."""
        ...

    def traverse_bfs(
        self,
        source_id: int,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        rel_types: Optional[List[str]] = None,
        relationship_types: Optional[List[str]] = None,
        min_depth: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResultDict]:
        """Perform BFS traversal from a source node.

        ``max_depth`` is the maximum traversal depth (default: core's
        ``DEFAULT_MAX_DEPTH``, 3), ``limit`` the maximum results returned
        (default: core's ``DEFAULT_TRAVERSAL_LIMIT``, 100), ``min_depth`` the
        minimum hop count included (default: core's
        ``TraversalConfig::default``, 1);
        ``timeout_ms`` is a wall-clock budget after which the partial result
        accumulated so far is returned (default: none).
        """
        ...

    def traverse_dfs(
        self,
        source_id: int,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        rel_types: Optional[List[str]] = None,
        relationship_types: Optional[List[str]] = None,
        min_depth: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResultDict]:
        """Perform DFS traversal from a source node (``min_depth`` and
        ``timeout_ms`` as for :meth:`traverse_bfs`). ``limit`` caps the
        results, not what is read: the ``max_depth`` neighbourhood is."""
        ...

    def traverse_bfs_parallel(
        self,
        source_ids: List[int],
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
        rel_types: Optional[List[str]] = None,
        relationship_types: Optional[List[str]] = None,
        min_depth: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> List[TraversalResultDict]:
        """Perform multi-source BFS traversal with deduplication.

        Args:
            source_ids: List of starting node IDs
            max_depth: Maximum traversal depth (default: core's ``DEFAULT_MAX_DEPTH``, 3)
            limit: Maximum results to return (default: core's ``DEFAULT_TRAVERSAL_LIMIT``, 100)
            rel_types: Optional relationship type filter
            relationship_types: Alias for rel_types
            min_depth: Minimum hops included (default: core's ``TraversalConfig::default``, 1)
            timeout_ms: Wall-clock budget in milliseconds (default: none)
        """
        ...

    def search_by_embedding(
        self,
        query: Union[List[float], "np.ndarray"],
        k: Optional[int] = 10,
        *,
        principal: Optional[str] = None,
        tenant: Optional[str] = None,
    ) -> List[SearchResultDict]:
        """Search for similar nodes by embedding vector.

        ``principal`` / ``tenant`` are forwarded to the read gate.

        Raises:
            ValueError: If the collection has no embeddings (``VELES-015``)
                or the query's dimension is not the collection's.
            PermissionError: If the read gate denies the read.
        """
        ...

    def query(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[SearchResultDict]:
        """Execute a VelesQL query (SELECT or MATCH).

        The statement reads this collection, whatever its ``FROM`` names:
        the top-level ``FROM`` and every ``UNION`` / ``INTERSECT`` /
        ``EXCEPT`` operand written with the same name (which stays usable as
        an alias, so ``other.price`` still resolves), a ``JOIN`` or scalar
        subquery on that same written name, ``SELECT EDGES``, a ``MATCH``
        (whatever a ``_collection`` key in ``params`` says) and the statement
        an ``EXPLAIN`` carries. A statement that reads any other collection
        (:meth:`ParsedStatement.read_collections`) — a ``JOIN``, a scalar
        subquery, an operand or a MATCH ``@collection`` naming it — is
        refused with ``VelesQLError``; run it through
        :meth:`Database.execute_query`. ``SHOW`` / ``DESCRIBE`` run as
        written.

        Args:
            query_str: VelesQL query string
            params: Query parameters (vectors as lists/numpy arrays, scalars)

        Returns:
            List of result dicts; an aggregate (``COUNT``, ``SUM``, ``AVG``,
            ``MIN``, ``MAX``, or a ``GROUP BY``) returns its rows instead: one
            dict of its values without ``GROUP BY``, one per group with it.

        Raises:
            ValueError: If the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): a collection's query methods run reads only, since
                a write names its own target. Use ``Database.execute_query``.
        """
        ...

    def match_query(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
        vector: Optional[List[float]] = None,
        threshold: Optional[float] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a MATCH graph traversal query.

        ``RETURN ... ORDER BY`` and a post-sort ``LIMIT`` are honored,
        ranking results identically to the SQL ``query`` path.

        Args:
            query_str: VelesQL MATCH query (Cypher-like syntax)
            params: Query parameters
            vector: Optional query vector for similarity scoring
            threshold: Optional score bound for ``vector``: a row scoring
                below it under a similarity metric (cosine, dot, jaccard), or
                above it under a distance metric (euclidean, hamming), is
                dropped. Omitted (the default), every scored row is kept.

        Returns:
            List of dicts with keys: node_id, depth, path, bindings, score, projected

        Raises:
            ValueError: If ``threshold`` is NaN or infinite, or given
                without ``vector`` (no row is scored).
        """
        ...

    def explain(
        self, query_str: str, params: Optional[Dict[str, Any]] = None
    ) -> Dict[str, Any]:
        """Return query execution plan (EXPLAIN).

        The statement is retargeted onto this graph collection and planned
        by :meth:`Database.explain`; MATCH queries report a real traversal
        strategy. ``params`` are accepted for parity; a plan binds none.

        Args:
            query_str: VelesQL query string
            params: Optional query parameters.

        Returns:
            Dict with keys ``tree``, ``estimated_cost_ms``,
            ``filter_strategy``, ``index_used``, ``cache_hit``,
            ``plan_reuse_count``.

        Raises:
            ValueError: For a statement this handle refuses or a
                semantically invalid one.
        """
        ...

    def explain_analyze(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Execute a query with instrumentation and return plan with actual stats.

        Args:
            query_str: VelesQL query string.
            params: Optional query parameters.

        Returns:
            Dict with keys:
                - ``plan`` (dict): The execution plan.
                - ``actual_stats`` (dict or None): Execution statistics with
                  ``actual_rows``, ``actual_time_ms``, ``loops``,
                  ``nodes_visited``, ``edges_traversed``.
                - ``node_stats`` (list[dict] or None): Per-node **estimated**
                  statistics (heuristic, not measured) with ``node_label``,
                  ``actual_time_ms``, ``actual_rows``. Check ``estimated``
                  flag to distinguish heuristic values from future measured ones.

        Raises:
            ValueError: If the query does not parse or is invalid for this
                database, or if the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): EXPLAIN ANALYZE executes it, so it runs reads
                only, like ``query``. Use ``Database.execute_query``.
            PermissionError: If the database's observer refuses it.
            VelesDBError: If execution fails in the engine.
        """
        ...

    def query_ids(
        self,
        velesql: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a VelesQL query returning only IDs and scores.

        Returns:
            List of dicts with 'id' and 'score' fields

        Raises:
            ValueError: If the statement writes (DDL, DML, ``TRAIN``,
                ``FLUSH``): a collection's query methods run reads only, since
                a write names its own target. Use ``Database.execute_query``.
        """
        ...

    def flush(self) -> None:
        """Flush all graph state to disk."""
        ...

    def flush_full(self) -> None:
        """Full durability flush including WAL serialization.

        Use on graceful shutdown to avoid a full WAL replay on next startup.
        """
        ...

    def __len__(self) -> int:
        """Return the number of nodes stored in the graph.

        Every node counts once, whether it carries an embedding, a payload
        (``upsert_node_payload``, or any node of a graph without embeddings)
        or both: the ids ``all_node_ids()`` lists.
        """
        ...

    def count(self) -> int:
        """Return the number of nodes stored in the graph (``len()``)."""
        ...

    def is_empty(self) -> bool:
        """Return True when the graph stores no node at all
        (``count() == 0``)."""
        ...

    def get(self, ids: List[int]) -> List[Optional[Dict[str, Any]]]:
        """Get stored nodes by id.

        Every stored node is returned, payload-only ones included; a node
        without an embedding has no ``vector`` key.

        Args:
            ids: List of node IDs to retrieve

        Returns:
            List of node dicts (or None for missing IDs)
        """
        ...

    def delete(self, ids: List[int]) -> None:
        """Delete points by their IDs.

        Args:
            ids: List of point IDs to delete
        """
        ...

    def remove_edge(self, edge_id: int) -> bool:
        """Remove a specific edge by its ID.

        Returns:
            True if the edge existed and was removed
        """
        ...

    def try_remove_edge(self, edge_id: int) -> bool:
        """Remove an edge by ID, telling "absent" from "WAL refused".

        Returns:
            True if the edge existed and was removed, False if absent.

        Raises:
            VelesDBError: If the write-ahead log refused the removal
                (VELES-006); the edge stays in place.
        """
        ...

    def truncate(self) -> Tuple[int, int]:
        """Remove every edge, then every node (the rule VelesQL ``TRUNCATE``
        follows). Not atomic: removals before a failure stay applied.

        Returns:
            ``(edges_removed, nodes_removed)``.
        """
        ...

    def scroll_batch(
        self,
        cursor: Optional[int] = None,
        batch_size: Optional[int] = None,
        filter: Optional[Dict[str, Any]] = None,
    ) -> Tuple[List[Dict[str, Any]], Optional[int]]:
        """Scroll graph nodes in ascending-ID batches (stateless, same shape
        as :meth:`Collection.scroll_batch`).

        ``batch_size`` omitted: 100 nodes, or the database's
        ``search.max_results`` when that is lower.

        Returns:
            ``(points, next_cursor)``; ``next_cursor`` is ``None`` once the
            batch is empty.
        """
        ...

    def metrics(self) -> Dict[str, int]:
        """Operational graph metrics: ``edges_total``, ``edge_inserts_total``,
        ``edge_deletes_total``, ``traversals_total``,
        ``traversal_nodes_visited``."""
        ...

    def has_edge(self, edge_id: int) -> bool:
        """Return True when an edge with the given ID exists."""
        ...

    def __contains__(self, node_id: int) -> bool:
        """Membership test: ``node_id in graph`` (true if the graph stores the node: with an embedding, a payload or both)."""
        ...

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> bool:
        """Context manager exit — calls :py:meth:`close` and propagates exceptions."""
        ...

    def close(self) -> None:
        """Graceful shutdown: full durability flush including WAL serialization.

        Idempotent — safe to call multiple times.
        """
        ...


class PyGraphCollection(_GraphCollectionMembers):
    """Persistent graph collection with typed nodes, edges, and optional vector search."""

    def add_edge(self, edge: Dict[str, Any]) -> None:
        """Add an edge between two nodes.

        Both endpoints must already be stored as nodes (``upsert_node`` or
        ``upsert_node_payload``).

        Args:
            edge: Dict with keys: id (int), source (int), target (int),
                  label (str), properties (dict, optional)

        Raises:
            KeyError: If the source or target node is not stored.
            EdgeExistsError: If an edge with that id already exists.
        """
        ...

    def __enter__(self) -> "PyGraphCollection":
        """Context manager entry — returns ``self``."""
        ...


class GraphCollection(_GraphCollectionMembers):
    """Python compatibility wrapper returned by the graph-collection helpers.

    Returned by :meth:`Database.create_graph_collection` and
    :meth:`Database.get_graph_collection`. This is a delegating wrapper
    around :class:`PyGraphCollection` (composition, not inheritance —
    ``isinstance(g, PyGraphCollection)`` is False at runtime); unknown
    attributes delegate to the underlying :class:`PyGraphCollection`. The
    members both expose alike are declared once, on the stub-only
    ``_GraphCollectionMembers`` base; the members below are the
    facade-specific overrides and convenience aliases.
    """

    @overload
    def add_edge(self, edge: Dict[str, Any]) -> None:
        """Add an edge from the canonical dict shape."""
        ...

    @overload
    def add_edge(
        self,
        edge_id: int,
        /,
        *,
        source: int,
        target: int,
        label: str = "RELATED_TO",
        properties: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Add an edge using the explicit-id legacy shape."""
        ...

    @overload
    def add_edge(
        self,
        source: int,
        /,
        target: int,
        label: str = "RELATED_TO",
        weight: Any = None,
        *,
        id: int,
        properties: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Add edge ``id`` from ``source`` to ``target``: the positional is the source."""
        ...

    @overload
    def add_edge(
        self,
        source: int,
        /,
        target: int,
        label: str = "RELATED_TO",
        weight: Any = None,
    ) -> None:
        """Add an edge using the legacy no-id positional shape."""
        ...

    def add_node(
        self,
        node_id: int,
        payload: Optional[Dict[str, Any]] = None,
        vector: Optional[List[float]] = None,
    ) -> None:
        """Compatibility alias for :meth:`upsert_node`."""
        ...

    def bfs(
        self,
        start_id: int,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
    ) -> List[TraversalResultDict]:
        """Compatibility alias for :meth:`traverse_bfs`."""
        ...

    def dfs(
        self,
        start_id: int,
        max_depth: Optional[int] = None,
        limit: Optional[int] = None,
    ) -> List[TraversalResultDict]:
        """Compatibility alias for :meth:`traverse_dfs`."""
        ...

    def has_edge(self, edge_id: int) -> bool:
        """Return True when an edge with the given ID exists."""
        ...

    def __enter__(self) -> "GraphCollection":
        """Context manager entry — returns ``self``."""
        ...

    def close(self) -> None:
        """Flush and release the underlying graph collection."""
        ...


# =============================================================================
# Agent Memory Classes
# =============================================================================

class PySemanticMemory:
    """Long-term knowledge storage with vector similarity search."""

    def store(self, id: int, content: str, embedding: List[float]) -> None:
        """Store a knowledge fact with its embedding.

        Args:
            id: Unique identifier for the fact
            content: Text content of the knowledge
            embedding: Vector representation
        """
        ...

    def store_with_ttl(
        self,
        id: int,
        content: str,
        embedding: List[float],
        ttl_seconds: int,
    ) -> None:
        """Store a knowledge fact with its embedding and a TTL.

        The entry becomes eligible for expiry once ``ttl_seconds`` have
        elapsed (enforced on query and by :meth:`AgentMemory.auto_expire`).
        A ``ttl_seconds`` of ``0`` expires the fact immediately.

        Args:
            id: Unique identifier for the fact
            content: Text content of the knowledge
            embedding: Vector representation
            ttl_seconds: Time-to-live in seconds
        """
        ...

    def query(
        self,
        embedding: List[float],
        top_k: int = 10,
        quality: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Query semantic memory by similarity.

        Args:
            embedding: Query vector
            top_k: Number of results to return (default: 10)
            quality: Search quality for this query, as
                :meth:`Collection.search_with_quality` takes it: ``"fast"``,
                ``"balanced"``, ``"accurate"``, ``"perfect"``, ``"autotune"``,
                ``"custom:<ef>"`` or ``"adaptive:<min_ef>:<max_ef>"``, each ef
                in 16-4096. ``None`` (default) keeps the collection's own
                quality.

        Returns:
            List of dicts with 'id', 'score', 'content' keys

        Raises:
            ValueError: If ``quality`` names no mode, or gives an ef outside
                16-4096.
        """
        ...

    def delete(self, id: int) -> None:
        """Delete a knowledge fact by ID."""
        ...

    def serialize(self) -> bytes:
        """Serialize all stored facts to a bytes blob for snapshotting.

        The blob omits TTL state; use :meth:`AgentMemory.snapshot` for a
        full round-trip including expiry.
        """
        ...

    def deserialize(self, data: bytes) -> None:
        """Replace semantic memory state from a :meth:`serialize` blob."""
        ...

    def __repr__(self) -> str: ...


class PyEpisodicMemory:
    """Event timeline with temporal and similarity queries."""

    def record(
        self,
        event_id: int,
        description: str,
        timestamp: int,
        embedding: Optional[List[float]] = None,
    ) -> None:
        """Record an event in episodic memory."""
        ...

    def record_with_ttl(
        self,
        event_id: int,
        description: str,
        timestamp: int,
        ttl_seconds: int,
        embedding: Optional[List[float]] = None,
    ) -> None:
        """Record an event with a TTL in one durable call.

        The expiry is persisted to the reserved ``_veles_expires_at``
        payload field, so the TTL survives a restart. A ``ttl_seconds``
        of ``0`` expires the event immediately.
        """
        ...

    def recent(
        self,
        limit: int = 10,
        since: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        """Get recent events.

        Returns:
            List of dicts with 'id', 'description', 'timestamp' keys
        """
        ...

    def recall_similar(
        self,
        embedding: List[float],
        top_k: int = 10,
    ) -> List[Dict[str, Any]]:
        """Find similar events by embedding.

        Returns:
            List of dicts with 'id', 'description', 'timestamp', 'score' keys
        """
        ...

    def older_than(
        self,
        before: int,
        limit: int = 10,
    ) -> List[Dict[str, Any]]:
        """Get events older than a given Unix timestamp.

        Returns:
            List of dicts with 'id', 'description', 'timestamp' keys
        """
        ...

    def delete(self, event_id: int) -> None:
        """Delete an event by ID."""
        ...

    def __repr__(self) -> str: ...


class PyProceduralMemory:
    """Learned patterns with confidence scoring and reinforcement."""

    def learn(
        self,
        procedure_id: int,
        name: str,
        steps: List[str],
        embedding: Optional[List[float]] = None,
        confidence: float = 0.5,
    ) -> None:
        """Learn a new procedure/pattern."""
        ...

    def learn_with_ttl(
        self,
        procedure_id: int,
        name: str,
        steps: List[str],
        ttl_seconds: int,
        embedding: Optional[List[float]] = None,
        confidence: float = 0.5,
    ) -> None:
        """Learn a procedure with a TTL in one durable call.

        The expiry is persisted to the reserved ``_veles_expires_at``
        payload field, so the TTL survives a restart. A ``ttl_seconds``
        of ``0`` expires the procedure immediately.
        """
        ...

    def recall(
        self,
        embedding: List[float],
        top_k: int = 10,
        min_confidence: float = 0.0,
    ) -> List[Dict[str, Any]]:
        """Recall procedures by similarity.

        Returns:
            List of dicts with 'id', 'name', 'steps', 'confidence', 'score' keys
        """
        ...

    def reinforce(self, procedure_id: int, success: bool) -> None:
        """Reinforce a procedure based on success/failure.

        Updates confidence: +0.1 on success, -0.05 on failure.
        """
        ...

    def list_all(self) -> List[Dict[str, Any]]:
        """List all stored procedures.

        Returns:
            List of dicts with 'id', 'name', 'steps', 'confidence', 'score' keys
        """
        ...

    def delete(self, procedure_id: int) -> None:
        """Delete a procedure by ID."""
        ...

    def __repr__(self) -> str: ...


class AgentMemory:
    """Unified agent memory with semantic, episodic, and procedural subsystems.

    Example:
        >>> db = Database("./agent_data")
        >>> memory = db.agent_memory()
        >>> memory.semantic.store(1, "Paris is in France", embedding)
        >>> memory = AgentMemory(db, dimension=768)
    """

    def __init__(
        self,
        db: Database,
        dimension: Optional[int] = None,
        snapshot_dir: Optional[str] = None,
        max_snapshots: int = 10,
    ) -> None:
        """Create a new AgentMemory from a Database.

        Args:
            db: Database instance
            dimension: Embedding dimension (default: 384)
            snapshot_dir: Optional directory to enable versioned snapshots
            max_snapshots: Number of snapshots to retain (default: 10)
        """
        ...

    @property
    def semantic(self) -> PySemanticMemory: ...
    @property
    def episodic(self) -> PyEpisodicMemory: ...
    @property
    def procedural(self) -> PyProceduralMemory: ...
    @property
    def dimension(self) -> int: ...

    def set_semantic_ttl(self, id: int, ttl_seconds: int) -> bool:
        """Set a TTL (seconds) for a semantic memory entry.

        The TTL is namespaced to semantic memory and never expires an
        episodic or procedural row sharing the same numeric id.

        Returns:
            ``True`` if ``id`` names a live semantic fact and the TTL was
            set; ``False`` (no-op) when no such fact exists.
        """
        ...

    def set_episodic_ttl(self, id: int, ttl_seconds: int) -> bool:
        """Set a TTL (seconds) for an episodic memory entry.

        Namespaced to episodic memory (no cross-subsystem expiry).

        Returns:
            ``True`` if ``id`` names a live event and the TTL was set;
            ``False`` (no-op) when no such event exists.
        """
        ...

    def set_procedural_ttl(self, id: int, ttl_seconds: int) -> bool:
        """Set a TTL (seconds) for a procedural memory entry.

        Namespaced to procedural memory (no cross-subsystem expiry).

        Returns:
            ``True`` if ``id`` names a live procedure and the TTL was set;
            ``False`` (no-op) when no such procedure exists.
        """
        ...

    def set_semantic_ttl_durable(self, id: int, ttl_seconds: int) -> None:
        """Durably set the TTL (seconds) of an existing semantic fact.

        Unlike :meth:`set_semantic_ttl` (in-memory map only, lost on
        restart), the expiry is persisted to the reserved
        ``_veles_expires_at`` payload field and survives a restart.
        A ``ttl_seconds`` of ``0`` expires the fact immediately.

        Raises:
            KeyError: If no semantic fact with ``id`` exists.
        """
        ...

    def set_episodic_ttl_durable(self, id: int, ttl_seconds: int) -> None:
        """Durably set the TTL (seconds) of an existing episodic event.

        Unlike :meth:`set_episodic_ttl` (in-memory map only, lost on
        restart), the expiry is persisted to the reserved
        ``_veles_expires_at`` payload field and survives a restart.
        A ``ttl_seconds`` of ``0`` expires the event immediately.

        Raises:
            KeyError: If no event with ``id`` exists.
        """
        ...

    def set_procedural_ttl_durable(self, id: int, ttl_seconds: int) -> None:
        """Durably set the TTL (seconds) of an existing procedure.

        Unlike :meth:`set_procedural_ttl` (in-memory map only, lost on
        restart), the expiry is persisted to the reserved
        ``_veles_expires_at`` payload field and survives a restart.
        A ``ttl_seconds`` of ``0`` expires the procedure immediately.

        Raises:
            KeyError: If no procedure with ``id`` exists.
        """
        ...

    def auto_expire(self) -> Dict[str, int]:
        """Expire entries past their TTL and consolidate old episodes.

        Returns:
            Dict with 'semantic_expired', 'episodic_expired',
            'procedural_expired', 'episodic_consolidated',
            'procedural_evicted' counts, plus a 'consolidation_truncated'
            bool — ``True`` when consolidation hit the per-cycle cap and
            more old episodes remain (call :meth:`auto_expire` again to
            drain them).
        """
        ...

    def evict_low_confidence_procedures(self, min_confidence: float) -> int:
        """Evict procedures whose confidence is below the threshold.

        Returns:
            Number of procedures evicted.
        """
        ...

    def snapshot(self) -> int:
        """Create a versioned snapshot of the current memory state.

        Requires ``snapshot_dir`` to have been provided at construction.

        Returns:
            The version number of the created snapshot.
        """
        ...

    def load_latest_snapshot(self) -> int:
        """Load the most recent snapshot, restoring all subsystems.

        Returns:
            The version number of the loaded snapshot.
        """
        ...

    def load_snapshot_version(self, version: int) -> None:
        """Load a specific snapshot version, restoring all subsystems."""
        ...

    def rollback(self, version: int) -> None:
        """Compatibility alias for :meth:`load_snapshot_version`."""
        ...

    def list_snapshot_versions(self) -> List[int]:
        """List all available snapshot version numbers."""
        ...

    def query_semantic(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a VelesQL query against the semantic memory collection.

        Args:
            query_str: VelesQL query string (e.g. ``WHERE vector NEAR $v``)
            params: Optional query parameters (vectors as lists, scalars)

        Returns:
            List of result dicts.
        """
        ...

    def query_episodic(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a VelesQL query against the episodic memory collection."""
        ...

    def query_procedural(
        self,
        query_str: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Execute a VelesQL query against the procedural memory collection."""
        ...

    def __repr__(self) -> str: ...


class MemoryService:
    """Local-first agent memory with the ``why()`` graph wedge.

    Stores and retrieves facts using vector similarity (``hash`` embedder,
    offline/deterministic; or ``ollama`` for real semantic recall).  A typed
    edge graph lets :meth:`why` return the multi-hop subgraph that explains a
    decision — the wedge plain ``recall`` misses.

    Example:
        >>> from velesdb import MemoryService
        >>> mem = MemoryService("./agent_mem")
        >>> pr = mem.remember("PR #42 swaps the mutex for parking_lot")
        >>> d  = mem.remember("we chose parking_lot to avoid lock poisoning",
        ...                   links=[(pr, "decided_in")])
        >>> mem.why("why did we choose parking_lot")["nodes"]
    """

    def __init__(
        self,
        path: str,
        embedder: Optional[str] = None,
        ollama_url: Optional[str] = None,
        ollama_model: Optional[str] = None,
        search_quality: Optional[str] = None,
    ) -> None:
        """Open or create a memory store at ``path``.

        Args:
            path: Store directory (created if missing; memory never leaves it).
            embedder: ``"hash"`` (offline/deterministic), ``"ollama"`` (real
                semantic recall via a local model) or ``"openai"`` (an
                OpenAI-compatible endpoint configured from the environment).
                Omitted (``None``), ``VELESDB_MEMORY_EMBEDDER`` decides, and
                ``"hash"`` applies when it is unset; an explicit value wins
                over the environment.
            ollama_url: Ollama server URL (used when ``embedder="ollama"``).
            ollama_model: Ollama model name (used when ``embedder="ollama"``).
            search_quality: Recall quality: ``"fast"``, ``"balanced"``,
                ``"accurate"``, ``"perfect"``, ``"autotune"``,
                ``"custom:<ef>"`` or ``"adaptive:<min_ef>:<max_ef>"``, each ef
                in 16-4096. An explicit value wins over
                ``VELESDB_MEMORY_SEARCH_QUALITY``; omitting both keeps the
                collection's own quality.

        Opening with ``"hash"`` emits one degraded-recall notice on stderr.
        Set ``VELESDB_MEMORY_QUIET=1`` to suppress it for deliberate offline use.

        Raises:
            ValueError: If ``embedder`` is not ``"hash"``, ``"ollama"`` or
                ``"openai"``, its configuration is invalid (a malformed URL, an
                ``"openai"`` endpoint missing its URL or model), or
                ``search_quality`` is not a quality.
            RuntimeError: If the store cannot be opened.
        """
        ...

    def remember(
        self,
        fact: str,
        links: Optional[List[Tuple[int, str]]] = None,
        metadata: Optional[Dict[str, Any]] = None,
        ttl_seconds: Optional[int] = None,
    ) -> Dict[str, Any]:
        """Store a fact and return ``{"id": ..., "similar": [...]}``.

        ``similar`` lists the at-most-5 pre-existing memories nearest to the
        stored fact (each ``{"id", "score"}``, raw similarity, the fact
        itself and internal hubs excluded); check it before deciding which
        candidates deserve an explicit ``links`` edge.

        Args:
            fact: The text to remember.
            links: Optional list of ``(target_id, relation)`` tuples that
                create typed outgoing edges from this fact.
            metadata: Optional dict of key/value pairs for later filtering.
                Keys starting with ``_veles_`` are reserved.
            ttl_seconds: Optional durable time-to-live in seconds. The fact
                expires (and stops being recalled) after this delay, surviving a
                restart. Omit for a permanent memory, including when re-storing a
                fact that already had an expiry — only what this call supplies is
                applied. An explicit ``0`` is REFUSED, because a caller writing
                ``0`` means "expire now", not "never".

        Returns:
            ``{"id": <int>, "similar": [{"id": <int>, "score": <float>}]}``.

        Raises:
            ValueError: If ``fact`` is empty or ``metadata`` contains a
                reserved key.
            KeyError: If a ``links`` target id does not exist.
        """
        ...

    def recall(
        self,
        query: str,
        k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]:
        """Recall up to ``k`` memories similar to ``query``.

        Args:
            query: Free-text query.
            k: Maximum number of results (default: 10).
            filter: Optional exact-match metadata filter dict.

        Returns:
            List of ``{"id": int, "score": float, "content": str,
            "metadata": Optional[Dict[str, Any]]}`` dicts. Ranking blends
            similarity with each fact's learned confidence (see
            :meth:`feedback`), so the order is not pure similarity —
            ``score`` is always the raw similarity, never the blended
            value. ``metadata`` carries whatever the fact was stored
            with, or ``None`` if it has none.
        """
        ...

    def recall_where(
        self,
        query: str,
        filters: List[Tuple[str, str, Any]],
        k: int = 10,
    ) -> List[Dict[str, Any]]:
        """Fused vector + ``ColumnStore`` recall with range/comparison filters.

        Like :meth:`recall`, but ``filters`` support ranges/comparisons
        (not just exact-match), so numeric/temporal facets become queryable.

        Args:
            query: Free-text query.
            filters: List of ``(field, op, value)`` tuples, where ``op`` is
                one of ``"eq"``/``"ne"``/``"lt"``/``"le"``/``"gt"``/``"ge"``.
            k: Maximum number of results (default: 10).

        Returns:
            List of ``{"id": int, "score": float, "content": str,
            "metadata": Optional[Dict[str, Any]]}`` dicts, ordered by
            descending similarity score. ``metadata`` is the fact's stored
            metadata dict, or ``None`` if it carried none.

            Your own stored facts ONLY: entity hubs and the context compiler's
            artefacts (stored sources, compilation events, working contexts
            and their index) are internal scaffolding and never come back,
            whatever the predicate — including a ``"ne"`` one, which matches
            facts lacking the field entirely.

        Raises:
            ValueError: If an unknown filter ``op`` is given.
        """
        ...

    @overload
    def recall_fused(
        self,
        query: str,
        k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        *,
        date_field: None = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> List[Dict[str, Any]]: ...
    @overload
    def recall_fused(
        self,
        query: str,
        k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        *,
        date_field: str,
        options: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]: ...
    def recall_fused(
        self,
        query: str,
        k: int = 10,
        filter: Optional[Dict[str, Any]] = None,
        *,
        date_field: Optional[str] = None,
        options: Optional[Dict[str, Any]] = None,
    ) -> Union[List[Dict[str, Any]], Dict[str, Any]]:
        """Fused vector + graph recall (the tri-engine ranking).

        Like :meth:`recall`, but also walks the graph from the top vector hit
        and folds any connected fact into the ranking. Best when an answer
        needs a fact the ``query`` doesn't mention directly but a stored
        :meth:`relate` / :meth:`remember_extracted` link connects (multi-hop
        or temporal reasoning).

        Args:
            query: Free-text query.
            k: Maximum number of results (default: 10).
            filter: Optional exact-match metadata filter dict.
            date_field: Metadata key holding each fact's ``YYYYMMDD`` date. When
                given, the result is a dict with a dated timeline (see below);
                when ``None`` (default), a plain list is returned.
            options: Optional advanced fusion tuning
                ``{"hops": int, "graph_boost": float, "pool": int}`` (all keys
                optional). Omit for the proven defaults.

        Returns:
            Without ``date_field``: a list of ``{"id": int, "score": float,
            "content": str, "metadata": Optional[Dict[str, Any]]}`` dicts, most
            relevant first. With ``date_field``: a dict ``{"memories": [...],
            "dated_context": str, "now": Optional[str]}`` — the same memories
            plus a chronological, date-prefixed timeline and a "now" anchor.
        """
        ...

    def relate(self, from_id: int, to_id: int, relation: str) -> int:
        """Create a typed edge ``from_id → to_id``.

        Args:
            from_id: Source memory id.
            to_id: Target memory id.
            relation: Edge label (e.g. ``"decided_in"``).

        Returns:
            The new edge id.

        Raises:
            KeyError: If either id does not exist.
        """
        ...

    def unrelate(self, from_id: int, to_id: int, relation: str) -> dict[str, Any]:
        """Remove the typed edge(s) ``from_id -relation-> to_id``.

        ``relate``'s exact undo, so a mistaken edge no longer costs the facts
        at its endpoints: only the edge goes, both memories and any entity hub
        are untouched.

        Args:
            from_id: Source memory id.
            to_id: Target memory id.
            relation: Edge label to remove (e.g. ``"decided_in"``).

        Returns:
            ``{"found": bool, "removed": int}`` — ``removed`` counts the edges
            actually deleted, parallel duplicates included. Idempotent: an
            absent edge answers ``found=False`` instead of raising, so a
            cleanup can be replayed. The endpoints are deliberately not
            required to still exist — the edge of a forgotten fact is already
            gone.

        Raises:
            ValueError: If ``relation`` is empty or ``from_id == to_id`` —
                exactly what ``relate`` refuses.
        """
        ...

    def forget(self, id: int) -> bool:
        """Delete a memory by id.

        Args:
            id: The memory id to remove.

        Returns:
            ``True`` if a memory actually existed under ``id`` and was
            deleted, ``False`` if nothing was stored there (a stale id or a
            typo) — a no-op, not an error, but distinguishable from a real
            deletion.
        """
        ...

    def feedback(self, id: int, success: bool) -> float:
        """Reinforce (success=True) or weaken (False) a memory after use; returns the updated confidence [0,1].

        Args:
            id: The memory id that was used.
            success: Whether the memory was useful.

        Returns:
            The updated confidence, in ``[0.0, 1.0]``.

        Raises:
            KeyError: If ``id`` does not exist.
        """
        ...

    def why(
        self,
        decision: str,
        max_hops: int = 2,
        filter: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Explain a decision: best-matching memory plus its connected subgraph.

        ``max_hops`` is silently capped at 10 to prevent unbounded traversal
        on dense graphs (same limit as the MCP server).

        Args:
            decision: Free-text question or decision to explain.
            max_hops: Maximum graph hops from the seed memory (default: 2,
                capped at 10).
            filter: Optional exact-match metadata filter for the seed lookup.

        Returns:
            ``{"nodes": [{"id": int, "content": str, "hop": int}, ...],
               "edges": [{"from": int, "to": int, "relation": str}, ...],
               "truncated": bool}``.
            ``truncated`` is ``True`` when a width budget cut the walk — a
            subgraph sitting exactly at a cap is otherwise indistinguishable
            from a complete one.
        """
        ...

    def entity(self, name: str) -> Dict[str, Any]:
        """Everything the memory graph knows about a NAMED ENTITY.

        Answers a question *about* a thing ("how old is X", "who is X's
        father") rather than about the sentences mentioning it, which is all
        ``recall`` can return: entity hubs are deliberately invisible to
        ``recall``, so without this the attributes ``remember_extracted``
        builds would be unreachable.

        Args:
            name: Entity name, matched case-insensitively (the id is
                content-addressed, so it is stable across sessions).

        Returns:
            ``{"found": bool, "id": int, "name": str,
               "attributes": Dict[str, Any],
               "relations": [{"predicate": str, "target_id": int,
                              "target": str}, ...],
               "relations_in": [...the same shape...],
               "relations_truncated": bool,
               "relations_in_truncated": bool}``.
            ``found`` is ``False`` when nothing has ever mentioned that name;
            ``name`` still echoes the query in its canonical (trimmed,
            lowercased) form, so several lookups can be told apart.

            ``relations`` are the edges LEAVING the entity, ``relations_in``
            those pointing AT it — there, ``target_id``/``target`` name the
            far end the edge comes FROM. Without the second list a question
            is only answerable from one side: the graph holds
            ``camille --sister of--> theo``, so reading Theo's outgoing edges
            never finds Camille. Both are present on a miss too, empty.

            The ``*_truncated`` booleans say when the matching list is a
            PARTIAL view cut by a response budget — a list holding exactly
            the cap is otherwise indistinguishable from a cut one.
        """
        ...

    def remember_extracted(
        self,
        text: str,
        model: Optional[str] = None,
        url: Optional[str] = None,
        metadata: Optional[Dict[str, Any]] = None,
        extractor: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Extract atomic facts from ``text`` and store them.

        Automatically builds the entity graph the passage states.

        Args:
            text: Raw text to extract facts from.
            model: Ollama model, required by the ``"ollama"`` backend and
                ignored by ``"outline"``.
            url: Ollama server URL (default: ``http://localhost:11434``).
            metadata: Optional metadata applied to every extracted fact.
            extractor: Which backend to use, ``"ollama"``, ``"openai"`` or
                ``"outline"``; omitted, ``VELESDB_MEMORY_EXTRACTOR``, else
                ``"ollama"``. The remote backends read ``url``/``model`` from
                the arguments, else ``VELESDB_MEMORY_EXTRACTOR_URL`` /
                ``_MODEL``, and a credential from
                ``VELESDB_MEMORY_EXTRACTOR_API_TOKEN`` only. A ``text`` over
                the fact cap raises ``ValueError``. ``"outline"`` is deterministic and
                network-free — it reads the structure the passage STATES, one
                directive per line (``edge:``, ``attr:``, ``fact:``) — and
                stands to ``"ollama"`` exactly as the ``"hash"`` embedder
                does, so this method's whole contract is reachable with no
                model running.

        Returns:
            ``{"ids": List[int], "skipped_over_cap": int}``.

            This used to return a bare list of ids, which could not say why
            it was short: nothing distinguished a passage holding three facts
            from one holding twelve of which nine were dropped for exceeding
            the embeddable cap. The dict is the breaking change that ends
            that silence (issue #1692).

        Raises:
            ValueError: If ``extractor`` names an unknown backend, or the
                ``"ollama"`` backend was selected without a ``model``.
            RuntimeError: If Ollama is unreachable or extraction fails.
        """
        ...

    def compile_context(self, request: Dict[str, Any]) -> Dict[str, Any]:
        """Compile context fragments into a token-budgeted, provenance-audited
        prompt context — deterministic, no LLM call.

        Delegates directly to the same ``velesdb_memory::context`` bridge the
        MCP ``compile_context`` tool and the Node binding use (no logic is
        reimplemented in the binding).

        Args:
            request: Same JSON shape as the MCP tool's input: ``{"query": str,
                "fragments": [{"content": str, "id"?: int, "kind"?: str,
                "priority"?: int, "metadata"?: dict}], "token_budget": int,
                "project"?: str, "target_model"?: str, "memory_scope"?: dict,
                "policy"?: dict}``.

        Returns:
            Same shape as the MCP tool's output: ``{"content": str,
            "sections": [...], "decisions": [...], "sources": [...],
            "retrieval_handles": [...], "insights": dict, "risk": str,
            "warnings": [...]}``.
            Every u64 id (``fragment_id``, ``content_hash``, ``memory_id``,
            entries of ``fragment_ids``) is a native Python int (unlimited
            precision) — unlike the Node binding, which crosses ids as
            decimal strings.

        Raises:
            ValueError: If the request is malformed or the token budget
                cannot fit any content (e.g. ``token_budget=0``).
        """
        ...

    def compile_transcript(self, request: Dict[str, Any]) -> Dict[str, Any]:
        """One-call shortcut over ``compile_context`` for a raw transcript.

        Deterministically segments an agent-session transcript into turns
        (plain marker-based or JSONL) and, within each turn, into code/log/body
        sub-segments, then compiles the result exactly like
        ``compile_context``. Pure delegation to the same ``velesdb_memory``
        bridge the Node and WASM bindings relay.

        Args:
            request: Same JSON shape as the MCP ``compile_transcript`` tool's
                input MINUS ``path`` — ``{query, transcript, token_budget,
                project?, target_model?, policy?, segmentation?}``. Resolving
                a ``path`` needs the MCP server's ingest-roots allowlist,
                which this binding has no configuration surface for: read the
                file yourself and pass its content as ``transcript``.

        Returns:
            ``{"context": ..., "segmentation": ...}`` — ``context`` is the
            same shape as ``compile_context``'s output; ``segmentation`` is
            the detected format plus one audit entry per segment (index, turn,
            role, kind, byte range, ``fragment_id``).

        Raises:
            ValueError: If the transcript is empty, the request is malformed,
                or a forced segmentation format fails to parse.
        """
        ...

    def list_working_contexts(self, project: str) -> Dict[str, Any]:
        """Every session saved under ``project``, most-recently-saved first.

        Lets an agent discover what is resumable before guessing a session id
        at ``load_working_context``, or recover from a typo.

        Args:
            project: Project key the sessions were saved under.

        Returns:
            ``{"sessions": [{"session": str, "saved_at": int}, ...]}`` — the
            same wire shape as the MCP ``list_working_contexts`` tool and the
            Node/WASM bindings. Empty (never an error) when the project never
            saved anything.
        """
        ...

    def suggest_budget(
        self,
        target_model: str,
        reserve_tokens: int = 0,
    ) -> Dict[str, Any]:
        """Suggest a starting ``token_budget`` for ``compile_context``.

        Looked up in a static, committed model-name to context-window table
        (dated "as of"), NEVER a network call.

        Args:
            target_model: Model name, matched case-insensitively.
            reserve_tokens: Room to reserve for the response (default 0),
                mirroring ``compile_context``'s own
                ``policy.response_reserve_tokens``.

        Returns:
            ``{"window": Optional[int], "suggested_budget": Optional[int],
               "source": str}``. Both figures are ``None`` for a model absent
            from the table — an honest "unknown", never a guess.
        """
        ...

    def retrieve_context_source(self, handle: str) -> Dict[str, Any]:
        """Fetch back the exact original content behind a
        ``ctx://source/<hash>`` handle from a :meth:`compile_context` result.

        Args:
            handle: A ``ctx://source/<hash>`` handle from a compiled context.

        Returns:
            A dict shaped ``{"handle": str, "content": str, "media"?: ...}``, byte-for-byte
            the original fragment; ``media`` is present only when the
            fragment carried one.

        Raises:
            KeyError: If the handle is malformed or nothing is stored under it.
        """
        ...

    def context_savings(self, project: Optional[str] = None) -> Dict[str, Any]:
        """Aggregate the token (and cost) savings of past
        :meth:`compile_context` calls, optionally narrowed to one ``project``.

        Args:
            project: Restrict the aggregation to this project facet.

        Returns:
            ``{"events": int, "tokens_in": int, "tokens_out": int,
            "tokens_saved": int, "cost_saved_micros_by_currency": Dict[str,
            int], "truncated": bool}``. ``truncated`` is ``True`` when the
            sweep hit the recall cap.
        """
        ...

    def explain_compilation(
        self,
        request: Dict[str, Any],
        fragment_id: int,
        fragment_index: Optional[int] = None,
    ) -> Dict[str, Any]:
        """Explain why one fragment of a :meth:`compile_context` request was
        preserved, abstracted, externalized, dropped, or cached.

        Compilation is deterministic, so ``request`` is re-compiled (with
        event/source recording forced off) and the matching decision is
        returned — no server-side state needed. Delegates directly to the
        same ``velesdb_memory::context`` bridge the MCP
        ``explain_compilation`` tool and the Node binding use (no logic is
        reimplemented in the binding).

        Args:
            request: Same JSON shape as :meth:`compile_context`'s input.
            fragment_id: The fragment whose decision to return. Looked up by
                matching ``decisions[].fragment_id``, unless
                ``fragment_index`` is also given.
            fragment_index: Optional, 0-based position of the fragment in
                ``request["fragments"]``. When given, TAKES PRIORITY over
                ``fragment_id`` for locating the decision — unambiguous even
                when several fragments are byte-identical (and therefore
                share the same content-addressed ``fragment_id``): a plain
                ``fragment_id`` lookup always resolves to the FIRST such
                decision (the deduplication survivor's), never a dropped
                twin's.

        Returns:
            Same shape as one entry of :meth:`compile_context`'s
            ``decisions``: ``{"fragment_id": int, "content_hash": int,
            "action": str, "rule_id": str, "relevance": float, "risk": str,
            "reason": str, "memory_id"?: int, "handle"?: str}``.

        Raises:
            ValueError: If ``fragment_index`` is out of bounds, no fragment
                matches the selector, or the request is malformed.
        """
        ...

    def save_working_context(
        self,
        project: str,
        session: str,
        working: Dict[str, Any],
    ) -> int:
        """Persist ``working`` under ``project`` + ``session`` (idempotent
        upsert: saving again replaces the previous state).

        Args:
            project: Project facet.
            session: Session identifier.
            working: Same JSON shape as ``WorkingContext`` on the wire:
                ``{"goal"?: str, "active_constraints": [...],
                "verified_facts": [...], "open_hypotheses": [...],
                "decisions": [...], "exact_evidence": [...],
                "pending_actions": [str]}``.

        Returns:
            The stored system fact id (native Python int, unlimited precision).
        """
        ...

    def load_working_context(self, project: str, session: str) -> Dict[str, Any]:
        """The resumption envelope for ``project`` + ``session``.

        **BREAKING** (``velesdb-memory`` 0.12.0, relayed by the next
        ``velesdb`` wheel): returns the three-field envelope instead of the
        bare working context (or ``None``). The bare form collapsed two
        different answers into one — a project that never saved anything, and
        a typo in ``session`` that missed a session which does exist. Read
        ``["working"]`` for the previous return value.

        Deliberately NOT written as ``.. versionchanged:: 0.12.0``: Sphinx and
        IDE tooltips render that directive as "Changed in version 0.12.0" of
        THIS package, and this package is ``velesdb``, on the 4.x line. A
        reader pinned to 4.2.0 would compare 4.2.0 > 0.12.0, conclude the
        change was already behind them, keep an ``is None`` check that can
        never fire again, and restart on top of live work. 0.12.0 is the
        memory crate's version; the wheel has no such release.

        Args:
            project: Project facet.
            session: Session identifier.

        Returns:
            ``{"found": bool, "working": dict | None, "other_sessions":
            [str]}``. ``working`` is the same dict shape passed to
            :meth:`save_working_context`, or ``None`` when nothing was saved
            under this exact ``project``/``session``. ``other_sessions``
            lists the OTHER sessions of the same project — never the
            requested one — and is filled in on a HIT too: a typo that lands
            on another real session is the case a caller can least detect on
            its own. Ids stay native Python ints, unlike the JS bindings'
            decimal strings.
        """
        ...

    def memory_status(self) -> Dict[str, Any]:
        """The server's health, in the envelope the MCP ``memory_status``
        tool returns: which embedder runs (``embedder["semantic"] is False``
        means the offline ``hash`` default), what the store was filled by per
        its on-disk provenance record, the extraction wiring, and the corpus
        size (``memory["edges"] == 0`` means :meth:`why` has nothing to
        walk)."""
        ...

    def list_memories(
        self,
        cursor: Optional[int] = None,
        limit: int = 50,
        filter: Optional[Dict[str, Any]] = None,
        include_internal: bool = False,
    ) -> Dict[str, Any]:
        """One page of the store, ids ascending, TTL-expired facts skipped.

        Returns ``{"memories": [{"id", "id_str", "content", "metadata"}],
        "next_cursor": int | None}``. Pass ``next_cursor`` back as
        ``cursor`` to read the next page; ``None`` ends the walk. A filtered
        page may come back sparse — keep following the cursor.
        """
        ...


# ---------------------------------------------------------------------------
# Typed options dataclasses (Wave 3 Commit 10)
# ---------------------------------------------------------------------------


class HnswOptions:
    """Typed HNSW parameters for :meth:`Database.create_collection`.

    All fields are optional — an unspecified one comes from the database's
    ``[hnsw]`` section (:class:`HnswConfigOptions`), then from the
    auto-tuning for the collection's dimension. Replaces the v1.12 flat
    `m=`, `ef_construction=`, `expected_vectors=` kwargs.

    Example:
        >>> opts = HnswOptions(m=48, ef_construction=600)
        >>> db.create_collection("docs", dimension=768, hnsw=opts)
        >>> # Auto-tuned:
        >>> opts = HnswOptions.for_dataset_size(128, 1_000_000)
    """

    m: Optional[int]
    ef_construction: Optional[int]
    max_elements: Optional[int]
    alpha: Optional[float]
    pq_rescore_oversampling: Optional[int]

    def __init__(
        self,
        m: Optional[int] = None,
        ef_construction: Optional[int] = None,
        max_elements: Optional[int] = None,
        alpha: Optional[float] = None,
        pq_rescore_oversampling: Optional[int] = None,
    ) -> None: ...

    @staticmethod
    def for_dataset_size(dimension: int, expected_vectors: int) -> "HnswOptions":
        """Return an HnswOptions pre-tuned for a specific dataset size."""
        ...

    @staticmethod
    def fast() -> "HnswOptions":
        """Preset optimized for insertion speed (M=16, ef_construction=150)."""
        ...

    @staticmethod
    def turbo() -> "HnswOptions":
        """Preset for maximum insert throughput, at a lower recall."""
        ...

    @staticmethod
    def balanced(dimension: int) -> "HnswOptions":
        """Engine-default balanced preset for the given dimension."""
        ...

    @staticmethod
    def high_recall(dimension: int) -> "HnswOptions":
        """High-recall preset (engine default + 8 M, +200 ef_construction)."""
        ...

    @staticmethod
    def max_recall(dimension: int) -> "HnswOptions":
        """Tightest recall preset for the given dimension."""
        ...


class LimitsOptions:
    """Tenant-wide guard-rail limits mapped to core `LimitsConfig`.

    All fields are optional — unspecified fields fall back to the engine
    defaults (max_collections=1000, max_dimensions=4096, etc.).
    """

    max_collections: Optional[int]
    max_dimensions: Optional[int]
    max_vectors_per_collection: Optional[int]
    max_payload_size: Optional[int]
    max_perfect_mode_vectors: Optional[int]

    def __init__(
        self,
        max_collections: Optional[int] = None,
        max_dimensions: Optional[int] = None,
        max_vectors_per_collection: Optional[int] = None,
        max_payload_size: Optional[int] = None,
        max_perfect_mode_vectors: Optional[int] = None,
    ) -> None: ...


class AutoReindexOptions:
    """Per-collection auto-reindex policy mapped to `AutoReindexConfig`.

    Pass an instance to :meth:`Database.create_collection(..., auto_reindex=...)`
    to attach a runtime-only `AutoReindexManager`. Not persisted —
    re-attach after every `Database(path)`.
    """

    enabled: bool
    param_divergence_threshold: float
    min_size_for_reindex: int
    max_latency_regression_percent: float
    max_recall_regression_percent: float
    cooldown_secs: int

    def __init__(
        self,
        enabled: bool = True,
        param_divergence_threshold: float = 1.5,
        min_size_for_reindex: int = 10_000,
        max_latency_regression_percent: float = 10.0,
        max_recall_regression_percent: float = 2.0,
        cooldown_secs: int = 3_600,
    ) -> None: ...

    @staticmethod
    def disabled() -> "AutoReindexOptions":
        """Return a disabled configuration that never triggers a reindex."""
        ...


class SearchConfigOptions:
    """Global search defaults mapped to core `SearchConfig` (`[search]`).

    Distinct from the per-query :class:`SearchOptions`. Unspecified
    fields fall back to the engine defaults (default_mode="balanced",
    max_results=1000, query_timeout_ms=30000).
    """

    default_mode: Optional[str]
    ef_search: Optional[int]
    max_results: Optional[int]
    query_timeout_ms: Optional[int]

    def __init__(
        self,
        default_mode: Optional[str] = None,
        ef_search: Optional[int] = None,
        max_results: Optional[int] = None,
        query_timeout_ms: Optional[int] = None,
    ) -> None: ...


class HnswConfigOptions:
    """Database-wide HNSW defaults mapped to core `HnswConfig` (`[hnsw]`).

    Distinct from the per-collection :class:`HnswOptions`. `None` fields
    fall back to the engine defaults (m/ef_construction auto by
    dimension, max_layers=0 = auto).
    """

    m: Optional[int]
    ef_construction: Optional[int]
    max_layers: Optional[int]

    def __init__(
        self,
        m: Optional[int] = None,
        ef_construction: Optional[int] = None,
        max_layers: Optional[int] = None,
    ) -> None: ...


class StorageOptions:
    """Storage engine settings mapped to core `StorageConfig` (`[storage]`).

    Unspecified, `storage_mode` falls back to the engine default ("mmap").
    It is reserved: parsed but not yet applied by the engine.
    `data_dir`, `mmap_cache_mb` and `vector_alignment` were removed in
    7.0.0 (they had no engine counterpart); passing one raises `TypeError`.
    """

    storage_mode: Optional[str]

    def __init__(
        self,
        storage_mode: Optional[str] = None,
    ) -> None: ...


class QuantizationOptions:
    """Quantization settings mapped to core `QuantizationConfig`
    (`[quantization]`).

    `mode` is one of "none", "sq8", "binary", "pq", "rabitq". The `pq_*`
    fields are only valid with mode="pq" (where `pq_m` is required);
    combining them with any other mode raises `ValueError`.
    """

    mode: Optional[str]
    pq_m: Optional[int]
    pq_k: Optional[int]
    pq_opq_enabled: Optional[bool]
    pq_oversampling: Optional[int]
    rerank_enabled: Optional[bool]
    rerank_multiplier: Optional[int]
    auto_quantization: Optional[bool]
    auto_quantization_threshold: Optional[int]

    def __init__(
        self,
        mode: Optional[str] = None,
        pq_m: Optional[int] = None,
        pq_k: Optional[int] = None,
        pq_opq_enabled: Optional[bool] = None,
        pq_oversampling: Optional[int] = None,
        rerank_enabled: Optional[bool] = None,
        rerank_multiplier: Optional[int] = None,
        auto_quantization: Optional[bool] = None,
        auto_quantization_threshold: Optional[int] = None,
    ) -> None: ...


class VelesConfigOptions:
    """Global database-level configuration mapped to core `VelesConfig`.

    Exposes every engine section: `limits`, `search`, `hnsw`, `storage`
    and `quantization`. Unset sections stay at their engine defaults.
    Load a TOML file with :meth:`from_toml_path` / :meth:`from_toml`
    (engine-only semantics: a shell-owned `[server]`/`[logging]` table
    is ignored). There is no `wal_batch` section: the core removed that
    never-wired table in 7.0.0, and the concurrent WAL writer is a
    velesdb-premium Enterprise feature (docs/guides/WRITE_CONCURRENCY.md).
    """

    limits: Optional[LimitsOptions]
    search: Optional[SearchConfigOptions]
    hnsw: Optional[HnswConfigOptions]
    storage: Optional[StorageOptions]
    quantization: Optional[QuantizationOptions]

    def __init__(
        self,
        limits: Optional[LimitsOptions] = None,
        search: Optional[SearchConfigOptions] = None,
        hnsw: Optional[HnswConfigOptions] = None,
        storage: Optional[StorageOptions] = None,
        quantization: Optional[QuantizationOptions] = None,
    ) -> None: ...

    @staticmethod
    def from_toml(toml_str: str) -> "VelesConfigOptions":
        """Load engine configuration from an in-memory TOML string.

        Fail-fast: invalid TOML or an out-of-range value raises
        `ValueError` with the typed core message.
        """
        ...

    @staticmethod
    def from_toml_path(path: str) -> "VelesConfigOptions":
        """Load engine configuration from a TOML file path.

        Fail-fast: a missing file raises `FileNotFoundError`; invalid
        TOML or an out-of-range value raises `ValueError`.
        """
        ...
