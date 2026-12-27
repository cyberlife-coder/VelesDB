"""Python facade for VelesDB bindings.

This module re-exports the Rust extension API and provides a thin
backward-compatibility layer for legacy call patterns used by tests and
existing SDK consumers.
"""

from __future__ import annotations

import operator
import threading
from typing import Any, Iterable

from . import embed
from .dataframe_converter import first_vector as _first_vector

from velesdb.velesdb import (  # type: ignore[attr-defined]
    AgentMemory,
    AutoReindexOptions,
    Collection as _RawCollection,
    CollectionDroppedError,
    CollectionExistsError,
    CollectionNotFoundError,
    Database as _RawDatabase,
    DatabaseLockedError,
    DimensionMismatchError,
    CONDITION_TYPES,
    DISTANCE_METRICS,
    EdgeExistsError,
    FusionStrategy,
    GraphStore as _RawGraphStore,
    HnswConfigOptions,
    HnswOptions,
    LimitsOptions,
    MemoryService,
    ParsedStatement,
    PyEpisodicMemory,
    GraphCollection as PyGraphCollection,
    GraphSchema as PyGraphSchema,
    PyProceduralMemory,
    PySemanticMemory,
    QuantizationOptions,
    SearchConfigOptions,
    SearchOptions,
    STORAGE_MODES,
    StorageOptions,
    StreamingConfig,
    StreamingIngestConfig,
    TraversalResult,
    VelesConfigOptions,
    VelesDBError,
    VelesQL as _RawVelesQL,
    VelesQLParameterError,
    VelesQLSyntaxError,
    __version__,
    EXPIRES_AT_KEY,
    VELESQL_CONTRACT_VERSION,
    hash_edge_id,
    hash_id,
    metric_higher_is_better,
    metric_normalize,
    score_range,
    validate_search_quality,
)


def _as_id(value: Any) -> int:
    """Read ``value`` as a point, node or edge id: an integer, never a float
    or a str truncated or parsed into one.

    ``operator.index`` is the conversion the compiled binding applies to every
    id it takes, so the facade accepts and refuses exactly what it does: an
    ``int`` (``bool`` included) or an integer-like object such as a numpy
    integer, and a ``TypeError`` for anything else.
    """
    return operator.index(value)


def _normalize_metric(m: str) -> str:
    """Normalize a metric name to its canonical form.

    Delegates to the binding's ``metric_normalize``, which reads core's
    ``DistanceMetric::parse_alias`` table — the one alias table, so an alias
    core learns reaches this facade with the next wheel (#2095).
    """
    return metric_normalize(m)


class GraphStore:
    """Compatibility adapter for GraphStore call shapes."""

    def __init__(self, inner: _RawGraphStore | None = None) -> None:
        self._inner = inner or _RawGraphStore()
        self._legacy_edge_id = 1

    def __getattr__(self, name: str) -> Any:
        return getattr(self._inner, name)

    def _next_edge_id(self) -> int:
        edge_id = max(self._legacy_edge_id, self._inner.edge_count() + 1)
        while self.has_edge(edge_id):
            edge_id += 1
        self._legacy_edge_id += 1
        return edge_id

    def has_edge(self, edge_id: int) -> bool:
        return self._inner.has_edge(_as_id(edge_id))

    def add_edge(
        self,
        edge: Any,
        target: int | None = None,
        label: str | None = None,
        weight: Any | None = None,
        *,
        id: int | None = None,
        source: int | None = None,
        properties: dict[str, Any] | None = None,
    ) -> None:
        """Add an edge. Accepted forms:

        - ``add_edge({"id": 1, "source": 10, "target": 20, "label": "KNOWS"})``
        - ``add_edge(1, source=10, target=20, label="KNOWS")`` (id positional)
        - ``add_edge(10, 20, "KNOWS", id=1)`` (source positional, id keyword)
        - ``add_edge(10, 20, "KNOWS")`` (an id is assigned)

        Passing both ``id=`` and ``source=`` raises ``ValueError``.
        """
        if isinstance(edge, dict):
            self._inner.add_edge(edge)
            return

        self._inner.add_edge(
            _legacy_edge_to_dict(
                edge,
                target=target,
                label=label,
                weight=weight,
                edge_id=id,
                source=source,
                properties=properties,
                next_id=self._next_edge_id,
            )
        )

    def traverse_bfs(
        self,
        source: int,
        config: StreamingConfig | None = None,
        *,
        max_depth: int | None = None,
        limit: int | None = None,
        relationship_types: list[str] | None = None,
        direction: str = "forward",
        timeout_ms: int | None = None,
    ) -> list[TraversalResult]:
        """BFS from ``source``: a ``StreamingConfig``, or the keyword options."""
        cfg = _traversal_config(config, max_depth, limit, relationship_types, timeout_ms)
        if direction == "forward":
            return self._inner.traverse_bfs_streaming(source, cfg)
        # reverse / both run core's eager direction-aware BFS
        return self._inner.traverse_bfs(source, cfg, direction)

    def traverse_bfs_streaming(
        self,
        source: int,
        config: StreamingConfig | None = None,
        *,
        max_depth: int | None = None,
        limit: int | None = None,
        relationship_types: list[str] | None = None,
        timeout_ms: int | None = None,
    ) -> list[TraversalResult]:
        """Forward BFS from ``source``: a ``StreamingConfig``, or the keyword options."""
        cfg = _traversal_config(config, max_depth, limit, relationship_types, timeout_ms)
        return self._inner.traverse_bfs_streaming(source, cfg)

    def traverse_dfs(
        self,
        source: int,
        config: StreamingConfig | None = None,
        *,
        max_depth: int | None = None,
        limit: int | None = None,
        relationship_types: list[str] | None = None,
        timeout_ms: int | None = None,
    ) -> list[TraversalResult]:
        """DFS from ``source``: a ``StreamingConfig``, or the keyword options."""
        cfg = _traversal_config(config, max_depth, limit, relationship_types, timeout_ms)
        return self._inner.traverse_dfs(source, cfg)


def _traversal_config(
    config: StreamingConfig | None,
    max_depth: int | None,
    limit: int | None,
    relationship_types: list[str] | None,
    timeout_ms: int | None,
) -> StreamingConfig:
    """The one calling form of the three ``GraphStore`` traversals.

    A caller passes a ``StreamingConfig``, or keyword options this builds one
    from; an option left out takes ``StreamingConfig``'s own default. Both at
    once is refused: one of the two would be dropped without a word.
    """
    given = {
        key: value
        for key, value in (
            ("max_depth", max_depth),
            ("max_visited", limit),
            ("relationship_types", relationship_types),
            ("deadline_ms", timeout_ms),
        )
        if value is not None
    }
    if config is None:
        return StreamingConfig(**given)
    if given:
        raise TypeError(
            "a traversal takes a StreamingConfig or the keyword options "
            "max_depth, limit, relationship_types and timeout_ms, not both"
        )
    return config


def _legacy_edge_to_dict(
    edge_or_source: Any,
    *,
    target: int | None,
    label: str | None,
    weight: Any | None,
    edge_id: int | None,
    source: int | None,
    properties: dict[str, Any] | None,
    next_id: Any,
) -> dict[str, Any]:
    """Normalize legacy positional edge calls to the dict contract."""
    props = dict(properties or {})
    if isinstance(weight, dict):
        props.update(weight)
        weight = None
    elif weight is not None:
        props.setdefault("weight", weight)

    if edge_id is not None:
        # add_edge(source, target, label, id=n): the positional is the source.
        if source is not None:
            raise ValueError(
                "add_edge() got both id= and source=: pass the edge id "
                "positionally with source=, or the source positionally with id="
            )
        eid = _as_id(edge_id)
        edge_source = _as_id(edge_or_source)
    elif source is not None:
        # Explicit-id shape: add_edge(id, source=..., target=..., label=...)
        eid = _as_id(edge_or_source)
        edge_source = _as_id(source)
    else:
        # Legacy no-id shape: add_edge(source, target, label, weight=None)
        edge_source = _as_id(edge_or_source)
        eid = next_id()

    if target is None:
        raise ValueError("add_edge() requires a target node id")

    edge_dict: dict[str, Any] = {
        "id": eid,
        "source": edge_source,
        "target": _as_id(target),
        "label": label or "RELATED_TO",
    }
    if props:
        edge_dict["properties"] = props
    return edge_dict


class GraphCollection:
    """Compatibility adapter around the Rust GraphCollection binding."""

    def __init__(self, inner: PyGraphCollection) -> None:
        self._inner = inner
        self._legacy_edge_id = 1

    def __getattr__(self, name: str) -> Any:
        return getattr(self._inner, name)

    # Dunders are looked up on the type, past __getattr__: forward explicitly.
    def __len__(self) -> int:
        return self._inner.__len__()

    def __contains__(self, node_id: int) -> bool:
        return self._inner.__contains__(_as_id(node_id))

    def __enter__(self) -> "GraphCollection":
        return self

    def __exit__(self, _exc_type: Any, _exc_value: Any, _traceback: Any) -> bool:
        self._inner.close()
        return False

    def _next_edge_id(self) -> int:
        edge_id = max(self._legacy_edge_id, self._inner.edge_count() + 1)
        while self.has_edge(edge_id):
            edge_id += 1
        self._legacy_edge_id += 1
        return edge_id

    def has_edge(self, edge_id: int) -> bool:
        return self._inner.has_edge(_as_id(edge_id))

    def add_edge(
        self,
        edge: Any,
        target: int | None = None,
        label: str | None = None,
        weight: Any | None = None,
        *,
        id: int | None = None,
        source: int | None = None,
        properties: dict[str, Any] | None = None,
    ) -> None:
        """Add an edge. Accepted forms:

        - ``add_edge({"id": 1, "source": 10, "target": 20, "label": "KNOWS"})``
        - ``add_edge(1, source=10, target=20, label="KNOWS")`` (id positional)
        - ``add_edge(10, 20, "KNOWS", id=1)`` (source positional, id keyword)
        - ``add_edge(10, 20, "KNOWS")`` (an id is assigned)

        Passing both ``id=`` and ``source=`` raises ``ValueError``.
        """
        if isinstance(edge, dict):
            self._inner.add_edge(edge)
            return

        self._inner.add_edge(
            _legacy_edge_to_dict(
                edge,
                target=target,
                label=label,
                weight=weight,
                edge_id=id,
                source=source,
                properties=properties,
                next_id=self._next_edge_id,
            )
        )

    def add_node(
        self,
        node_id: int,
        payload: dict[str, Any] | None = None,
        vector: Iterable[float] | None = None,
    ) -> None:
        self._inner.upsert_node(_as_id(node_id), dict(payload or {}), vector)

    def bfs(
        self, start_id: int, max_depth: int | None = None, limit: int | None = None
    ) -> list[dict[str, Any]]:
        return self._inner.traverse_bfs(start_id, max_depth=max_depth, limit=limit)

    def dfs(
        self, start_id: int, max_depth: int | None = None, limit: int | None = None
    ) -> list[dict[str, Any]]:
        return self._inner.traverse_dfs(start_id, max_depth=max_depth, limit=limit)

    def close(self) -> None:
        self._inner.close()


class Collection:
    """Compatibility adapter around the Rust Collection binding."""

    def __init__(self, inner: _RawCollection) -> None:
        self._inner = inner

    def __getattr__(self, name: str) -> Any:
        return getattr(self._inner, name)

    def __len__(self) -> int:
        return self._inner.__len__()

    # Pythonic protocols (#426) — must live on the wrapper class because
    # CPython resolves dunder methods via slot lookup on type(obj),
    # bypassing __getattr__ delegation.
    def __contains__(self, point_id: int) -> bool:
        return self._inner.__contains__(_as_id(point_id))

    def __enter__(self) -> "Collection":
        return self

    def __exit__(self, _exc_type: Any, _exc_value: Any, _traceback: Any) -> bool:
        self._inner.close()
        return False

    def close(self) -> None:
        """Graceful shutdown: full durability flush including ``vectors.idx``.

        Idempotent — safe to call multiple times.
        """
        self._inner.close()

    def upsert(
        self,
        points_or_id: Any,
        vector: Iterable[float] | None = None,
        payload: dict[str, Any] | None = None,
    ) -> int:
        if vector is None:
            return self._inner.upsert(points_or_id)

        point = {"id": _as_id(points_or_id), "vector": list(vector)}
        if payload is not None:
            point["payload"] = payload
        return self._inner.upsert([point])

    def search(
        self,
        vector: Iterable[float] | None = None,
        top_k: int = 10,
        filter: dict[str, Any] | None = None,
        sparse_vector: Any | None = None,
        sparse_index_name: str | None = None,
        *,
        principal: str | None = None,
        tenant: str | None = None,
    ) -> list[dict[str, Any]]:
        """Search for similar vectors: dense, sparse, or hybrid (fused with RRF).

        The keyword shorthand over :py:meth:`search_request`, which takes the
        same parameters as one :py:class:`SearchOptions` and adds fusion and
        read-gate options.
        """
        opts = SearchOptions(
            vector=None if vector is None else list(vector),
            sparse_vector=sparse_vector,
            k=top_k,
            filter=filter,
            sparse_index_name=sparse_index_name,
            principal=principal,
            tenant=tenant,
        )
        return self._inner.search_request(opts)

    def search_request(self, opts: SearchOptions) -> list[dict[str, Any]]:
        """Search using a :py:class:`SearchOptions` builder (v1.15+).

        Preferred over :py:meth:`search` for new code.

        Args:
            opts: Populated :py:class:`SearchOptions` instance.

        Returns:
            List of dicts with ``id``, ``score``, and ``payload`` keys.
        """
        return self._inner.search_request(opts)

    def batch_search(
        self,
        queries: list[Any],
        top_k: int = 10,
        *,
        principal: str | None = None,
        tenant: str | None = None,
    ) -> list[list[dict[str, Any]]]:
        # `len()`, not truthiness: a 2-D numpy array has no truth value.
        if len(queries) > 0 and isinstance(queries[0], dict):
            # Pass dicts through to Rust, injecting the default top_k only
            # when the caller omitted both "top_k" and "topK".
            searches = []
            for q in queries:
                entry = dict(q)  # shallow copy to avoid mutating caller's dict
                if "top_k" not in entry and "topK" not in entry:
                    entry["top_k"] = top_k
                searches.append(entry)
        else:
            searches = [{"vector": list(v), "top_k": int(top_k)} for v in queries]
        return self._inner.batch_search(searches, principal=principal, tenant=tenant)

    def multi_query_search(
        self,
        vectors: list[list[float]],
        top_k: int = 10,
        fusion: Any = None,
        filter: dict[str, Any] | None = None,
        *,
        principal: str | None = None,
        tenant: str | None = None,
    ) -> list[dict[str, Any]]:
        """Multi-query search with result fusion.

        Args:
            vectors: List of query vectors.
            top_k: Number of results per query (default: 10).
            fusion: Optional FusionStrategy instance.
            filter: Optional metadata filter dict.
        """
        return self._inner.multi_query_search(
            vectors,
            top_k=top_k,
            fusion=fusion,
            filter=filter,
            principal=principal,
            tenant=tenant,
        )

    def stream_insert(self, points: list[dict[str, Any]]) -> int:
        """Streaming insert for real-time ingestion."""
        return self._inner.stream_insert(points)

    def search_batch_parallel(
        self,
        vectors: list[list[float]],
        top_k: int = 10,
        *,
        principal: str | None = None,
        tenant: str | None = None,
    ) -> list[list[dict[str, Any]]]:
        """Parallel batch search using rayon."""
        return self._inner.search_batch_parallel(
            vectors, top_k=top_k, principal=principal, tenant=tenant,
        )

    def search_with_quality(
        self,
        vector: Any,
        quality: str,
        top_k: int = 10,
        *,
        principal: str | None = None,
        tenant: str | None = None,
    ) -> list[dict]:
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
        return self._inner.search_with_quality(
            vector, quality, top_k, principal=principal, tenant=tenant,
        )

    def count(self) -> int:
        """Return the number of points in the collection."""
        return self._inner.count()


def _safe_len(vec: Any) -> int | None:
    """Return the length of ``vec`` if it has one, else None.

    Never iterates: measuring a one-shot iterator would consume the very
    vector about to be written.
    """
    try:
        return len(vec)
    except TypeError:
        return None


def _dimension_from_points(points_or_id: Any) -> int | None:
    """Detect the vector dimension from the first point of an upsert list."""
    if not (isinstance(points_or_id, list) and points_or_id):
        return None
    first = points_or_id[0]
    if not isinstance(first, dict):
        return None
    vec = first.get("vector")
    return None if vec is None else _safe_len(vec)


def _extract_dimension(points_or_id: Any, vector: Iterable[float] | None) -> int | None:
    """Return the vector dimension detectable from upsert arguments, or None."""
    if vector is not None:
        return _safe_len(vector)
    return _dimension_from_points(points_or_id)


def _bulk_numpy_dimension(name: str, vectors: Any, ids: Any, payloads: Any) -> int:
    """Return the dimension of an ``upsert_bulk_numpy`` batch for a pending
    collection, refusing — before the collection is created — the batches
    ``Collection.upsert_bulk_numpy`` refuses for their shape: anything but a
    2-D float32/float64 array (``TypeError``), and ids or payloads whose
    length is not the row count (``ValueError``). The messages are the
    compiled method's, which still runs every check once the collection
    exists.
    """
    import numpy as np

    if not (
        isinstance(vectors, np.ndarray)
        and vectors.ndim == 2
        and vectors.dtype in (np.float32, np.float64)
    ):
        raise TypeError(
            "vectors must be a 2-D numpy array of float32 or float64, got "
            f"{type(vectors).__name__}"
        )
    rows, dim = vectors.shape
    if dim == 0:
        raise ValueError(
            f"Cannot auto-detect dimension for collection '{name}' "
            "from upsert_bulk_numpy: vectors array has zero columns."
        )
    if len(ids) != rows:
        raise ValueError(f"ids length ({len(ids)}) must match vectors row count ({rows})")
    if payloads is not None and len(payloads) != rows:
        raise ValueError(
            f"payloads length ({len(payloads)}) must match vectors row count ({rows})"
        )
    return dim


class _PendingCollection:
    """Deferred vector collection whose dimension is auto-detected from the first upsert.

    Returned by :meth:`Database.create_collection` when ``dimension=None``.
    The underlying Rust collection is created lazily on the first call that
    supplies a vector, ensuring the caller never needs to know the dimension
    upfront.  All subsequent calls are transparently forwarded to the real
    :class:`Collection`.

    Thread-safe: a ``threading.Lock`` guards the one-time materialisation.
    """

    def __init__(
        self,
        db: "Database",
        name: str,
        metric: str,
        storage_mode: str,
        hnsw: Any,
        auto_reindex: Any,
    ) -> None:
        self._db = db
        self._name = name
        self._metric = metric
        self._storage_mode = storage_mode
        self._hnsw = hnsw
        self._auto_reindex = auto_reindex
        self._collection: Collection | None = None
        self._lock = threading.Lock()

    def _materialize(self, dimension: int) -> "Collection":
        with self._lock:
            if self._collection is None:
                self._collection = self._db._create_collection_with_dim(
                    self._name,
                    dimension,
                    self._metric,
                    self._storage_mode,
                    self._hnsw,
                    self._auto_reindex,
                )
        return self._collection  # type: ignore[return-value]

    def upsert(
        self,
        points_or_id: Any,
        vector: Iterable[float] | None = None,
        payload: dict[str, Any] | None = None,
    ) -> int:
        if vector is not None:
            # Refused before the collection exists, as Collection.upsert
            # refuses it.
            _as_id(points_or_id)
        # A one-shot iterator is read once, here: measured and written from
        # the same list.
        if vector is not None and not hasattr(vector, "__len__"):
            vector = list(vector)
        dim = _extract_dimension(points_or_id, vector)
        if dim is None:
            raise ValueError(
                f"Cannot auto-detect dimension for collection '{self._name}': "
                "the first upsert must include at least one point with a 'vector' key, "
                "or pass the 'vector' argument directly."
            )
        return self._materialize(dim).upsert(points_or_id, vector, payload)

    def upsert_bulk_numpy(
        self,
        vectors: Any,
        ids: Any,
        payloads: Any = None,
    ) -> int:
        dim = _bulk_numpy_dimension(self._name, vectors, ids, payloads)
        return self._materialize(dim).upsert_bulk_numpy(vectors, ids, payloads)

    def upsert_from_dataframe(self, df: Any, *, backend: str = "pandas") -> int:
        vec = _first_vector(df)
        if vec is None:
            raise ValueError(
                f"Cannot auto-detect dimension for collection '{self._name}' "
                "from upsert_from_dataframe: the DataFrame has no 'vector' "
                "column, or no non-null vector in it."
            )
        return self._materialize(len(vec)).upsert_from_dataframe(df, backend=backend)

    def __getattr__(self, name: str) -> Any:
        if self._collection is not None:
            return getattr(self._collection, name)
        raise AttributeError(
            f"Collection '{self._name}' has no dimension yet — "
            f"call upsert() with a vector to auto-detect dimension before calling '{name}'."
        )

    def _require_materialized(self, op: str) -> "Collection":
        """Return the materialised collection or raise a guiding error.

        Dunder methods (``len()``, ``in``, ``with``) are resolved on the type,
        not via :meth:`__getattr__`, so they must be forwarded explicitly once
        the underlying collection exists. (Mirrors :class:`Collection`, which is
        not iterable — use ``scroll()`` to stream points.)
        """
        if self._collection is None:
            raise RuntimeError(
                f"Collection '{self._name}' has no dimension yet — call upsert() "
                f"with a vector to auto-detect dimension before using {op}."
            )
        return self._collection

    def __len__(self) -> int:
        return len(self._require_materialized("len()"))

    def __contains__(self, point_id: Any) -> bool:
        return point_id in self._require_materialized("'in'")

    def __enter__(self) -> "Collection":
        return self._require_materialized("'with'").__enter__()

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> bool:
        return self._require_materialized("'with'").__exit__(exc_type, exc_value, traceback)

    def __repr__(self) -> str:
        return f"Collection(name={self._name!r}, dimension=<pending>)"


class Database:
    """Compatibility adapter around the Rust Database binding."""

    def __init__(
        self,
        path: str,
        config: VelesConfigOptions | None = None,
        observer: Any | None = None,
        observer_strict: bool = False,
    ) -> None:
        """Open or create a database.

        Args:
            path: Directory path for database storage.
            config: Optional :class:`VelesConfigOptions` applied at open time.
            observer: Optional callable invoked on collection lifecycle
                events as ``observer(event, **fields)``. ``event`` is one of
                ``"collection_created"`` (fields ``name``, ``kind``, where
                ``kind`` is ``"vector"``/``"metadata"``/``"graph"``/``"unknown"``),
                ``"collection_deleted"`` (``name``), ``"upsert"``
                (``collection``, ``point_count``), ``"query"``
                (``collection``, ``duration_us``), the read-path veto
                ``"query_request"`` (``collection``, ``operation``,
                ``principal``, ``tenant``), and the VelesQL vetoes
                ``"ddl_request"`` / ``"dml_mutation_request"``
                (``operation``, ``collection``). For ``"query_request"`` the
                return value decides the read: ``None``/``True`` allow,
                ``False``/a reason string deny, and a
                ``{"filter": "<VelesQL predicate>"}`` dict allow-with-scope
                (narrowing the read). For the two VelesQL vetoes,
                ``None``/``True`` allow and ``False``/a reason string deny.
                The observer is immutable once the database is opened.
            observer_strict: Failure policy for callback errors on the veto
                events (``"query_request"``, ``"ddl_request"``,
                ``"dml_mutation_request"``). Default ``False`` (fail-open): if
                the policy callback raises or returns an uninterpretable value,
                the operation is **allowed** so a bug in policy code never
                breaks reads or writes. Set ``True`` (fail-closed) for
                governance / RBAC deployments: the same error cases then
                **deny**. Explicit decisions
                (``None``/``True``/``False``/str/dict) are unaffected by this
                flag.

                In the embedded Python SDK every event fires from the core
                engine: the lifecycle events, the ``query_request`` read gate,
                the VelesQL vetoes, ``upsert`` (the core DML path and direct
                SDK writes alike) and ``query`` (once per completed search,
                VelesQL statement or ``match_query``).
        """
        self._inner = _RawDatabase(path, config, observer, observer_strict)

    def __getattr__(self, name: str) -> Any:
        return getattr(self._inner, name)

    def create_collection(
        self,
        name: str,
        dimension: int | None = None,
        metric: str = "cosine",
        storage_mode: str = "full",
        hnsw: HnswOptions | None = None,
        auto_reindex: AutoReindexOptions | None = None,
    ) -> "Collection | _PendingCollection":
        """Create a new vector collection.

        Args:
            name: Collection name.
            dimension: Vector dimension (e.g. 768 for BERT embeddings).
                Pass ``None`` (default) to auto-detect from the first
                ``upsert()`` call — no need to know the dimension upfront.
            metric: Distance metric (default ``"cosine"``). One of ``"cosine"``,
                ``"euclidean"``, ``"dot"``, ``"hamming"``, ``"jaccard"``.
            storage_mode: Storage mode (default ``"full"``). Accepted values
                (case-insensitive; aliases in parentheses):

                - ``"full"`` (``"f32"``): Full f32 precision — best recall.
                - ``"sq8"`` (``"int8"``): 8-bit scalar quantization — 4x compression.
                - ``"binary"`` (``"bit"``): 1-bit binary quantization — 32x compression.
                - ``"pq"`` (``"product_quantization"``): Product Quantization —
                  compression to ``2 × dim / m`` via trained codebooks (dim/4 at the default m = 8;
                  requires a training step).
                - ``"rabitq"``: RaBitQ — 1-bit with rotation + scalar correction,
                  32x compression; no recorded run measures its recall loss.

            hnsw: Optional :class:`HnswOptions` dataclass with typed HNSW
                parameters. Replaces the legacy v1.12 flat kwargs
                (``m=``, ``ef_construction=``, ``expected_vectors=``) —
                see the v1.13 CHANGELOG for the migration guide.
            auto_reindex: Optional :class:`AutoReindexOptions` dataclass.
                When provided, an ``AutoReindexManager`` is constructed and
                attached to the freshly-created collection; the policy is
                persisted in the collection config (schema v2) and restored
                automatically on every ``Database(path)`` open.

        Returns:
            :class:`Collection` when ``dimension`` is known, or a
            :class:`_PendingCollection` that auto-detects dimension on the
            first ``upsert()`` call when ``dimension=None``.
        """
        if dimension is None:
            return _PendingCollection(
                self, name, metric, storage_mode, hnsw, auto_reindex
            )
        return self._create_collection_with_dim(
            name, dimension, metric, storage_mode, hnsw, auto_reindex
        )

    def _create_collection_with_dim(
        self,
        name: str,
        dimension: int,
        metric: str,
        storage_mode: str,
        hnsw: HnswOptions | None,
        auto_reindex: AutoReindexOptions | None,
    ) -> "Collection":
        col = self._inner.create_collection(
            name, dimension, metric, storage_mode, hnsw, auto_reindex
        )
        return Collection(col)

    def get_collection(self, name: str) -> "Collection | None":
        col = self._inner.get_collection(name)
        if col is None:
            return None
        return Collection(col)

    def get_or_create_collection(
        self,
        name: str,
        dimension: int | None = None,
        metric: str = "cosine",
        storage_mode: str = "full",
        hnsw: HnswOptions | None = None,
        auto_reindex: AutoReindexOptions | None = None,
    ) -> "Collection | _PendingCollection":
        """Return an existing collection or create it if missing.

        When the collection already exists, its ``dimension`` and ``metric``
        are validated against the requested parameters (when ``dimension`` is
        provided). A ``ValueError`` is raised on mismatch. Other parameters
        (``storage_mode``, ``hnsw``, ``auto_reindex``) are ignored for the
        lookup path.

        Pass ``dimension=None`` to auto-detect from the first ``upsert()``
        call when creating a new collection, or to skip dimension validation
        when opening an existing one.

        Args and accepted storage modes are identical to :meth:`create_collection`.

        Returns:
            Existing :class:`Collection` if found, otherwise a freshly created
            one (or a :class:`_PendingCollection` when ``dimension=None`` and
            the collection does not yet exist).

        Raises:
            ValueError: If the existing collection has a different dimension
                or metric (only when ``dimension`` is not ``None``).
        """
        existing = self.get_collection(name)
        if existing is not None:
            if dimension is not None:
                existing_dim = existing._inner.dimension
                existing_metric = existing._inner.metric
                if existing_dim != dimension:
                    raise ValueError(
                        f"Collection '{name}' exists with dimension {existing_dim}, "
                        f"but requested dimension {dimension}. "
                        f"Use a different name or matching parameters."
                    )
                if _normalize_metric(existing_metric) != _normalize_metric(metric):
                    raise ValueError(
                        f"Collection '{name}' exists with metric '{existing_metric}', "
                        f"but requested metric '{metric}'. "
                        f"Use a different name or matching parameters."
                    )
            return existing
        return self.create_collection(
            name,
            dimension=dimension,
            metric=metric,
            storage_mode=storage_mode,
            hnsw=hnsw,
            auto_reindex=auto_reindex,
        )

    def create_metadata_collection(self, name: str) -> "Collection":
        col = self._inner.create_metadata_collection(name)
        return Collection(col)

    def create_graph_collection(
        self,
        name: str,
        dimension: int | None = None,
        metric: str = "cosine",
        schema: PyGraphSchema | None = None,
    ) -> GraphCollection:
        graph = self._inner.create_graph_collection(
            name,
            dimension=dimension,
            metric=metric,
            schema=schema,
        )
        return GraphCollection(graph)

    def get_graph_collection(self, name: str) -> "GraphCollection | None":
        graph = self._inner.get_graph_collection(name)
        if graph is None:
            return None
        return GraphCollection(graph)

    def execute_query(
        self,
        sql: str,
        params: dict | None = None,
    ) -> list[dict]:
        """Execute a VelesQL query string (SELECT, DDL, DML).

        Supports all VelesQL statements including:

        - SELECT ... FROM ... WHERE ...
        - CREATE [GRAPH|METADATA] COLLECTION ...
        - DROP COLLECTION [IF EXISTS] ...
        - INSERT EDGE INTO ...
        - DELETE FROM ... WHERE ...
        - DELETE EDGE ... FROM ...

        Args:
            sql: VelesQL query string.
            params: Optional parameter bindings (bare names, e.g., {"v": [0.1, 0.2]} for the ``$v`` placeholder).

        Returns:
            List of result dicts for SELECT queries, empty list for DDL/DML.

        Raises:
            ValueError: If the query does not parse or is invalid for this
                database.
            PermissionError: If the database's observer refuses it.
            VelesDBError: If execution fails in the engine.
        """
        if params is None:
            params = {}
        return self._inner.execute_query(sql, params)


class VelesQL:
    """Compatibility wrapper for VelesQL parser API."""

    def __init__(self) -> None:
        # Legacy code instantiates VelesQL(), while current API is static-only.
        pass

    @staticmethod
    def parse(query: str) -> ParsedStatement:
        return _RawVelesQL.parse(query)

    @staticmethod
    def is_valid(query: str) -> bool:
        return _RawVelesQL.is_valid(query)


__all__ = [
    "Database",
    "Collection",
    "SearchOptions",
    "FusionStrategy",
    "GraphStore",
    "GraphCollection",
    "StreamingConfig",
    "StreamingIngestConfig",
    "TraversalResult",
    "VelesQL",
    "ParsedStatement",
    "VelesQLSyntaxError",
    "VelesQLParameterError",
    "AgentMemory",
    "MemoryService",
    "PySemanticMemory",
    "PyEpisodicMemory",
    "PyProceduralMemory",
    "PyGraphCollection",
    "PyGraphSchema",
    # Typed VelesDB exception hierarchy (all inherit from `VelesDBError`).
    # Import them via `import velesdb` and catch the specific subclass
    # for actionable error handling; use `VelesDBError` as a catch-all.
    "VelesDBError",
    "CollectionNotFoundError",
    "CollectionExistsError",
    "DimensionMismatchError",
    "EdgeExistsError",
    "DatabaseLockedError",
    "CollectionDroppedError",
    # Typed options dataclasses (Wave 3 Commit 10). `HnswOptions` and
    # `AutoReindexOptions` are passed to `Database.create_collection`;
    # `LimitsOptions` wraps tenant-wide guard-rails; `VelesConfigOptions`
    # is the database-level wrapper passed to `Database(path, config=...)`.
    "HnswOptions",
    "LimitsOptions",
    "AutoReindexOptions",
    "VelesConfigOptions",
    # Engine config sections (issue #1549). Each maps 1:1 to a `[section]`
    # of the core `VelesConfig` TOML; attach them to `VelesConfigOptions`
    # or load a whole file via `VelesConfigOptions.from_toml_path`.
    # There is no `wal_batch` section (the core removed it in 7.0.0;
    # concurrent WAL writing is velesdb-premium Enterprise —
    # docs/guides/WRITE_CONCURRENCY.md); `server`/`logging` configure
    # hosting shells, not the embedded engine.
    "SearchConfigOptions",
    "HnswConfigOptions",
    "StorageOptions",
    "QuantizationOptions",
    # Canonical enum name sets, single-sourced from velesdb-core (tuples of str).
    "CONDITION_TYPES",
    "DISTANCE_METRICS",
    "STORAGE_MODES",
    # Core contracts, each a call into velesdb-core: the canonical
    # string -> u64 point id, a metric's score direction, and the search
    # quality grammar.
    "hash_id",
    "hash_edge_id",
    "score_range",
    "EXPIRES_AT_KEY",
    "VELESQL_CONTRACT_VERSION",
    "metric_higher_is_better",
    "metric_normalize",
    "validate_search_quality",
    "embed",
    "__version__",
]
