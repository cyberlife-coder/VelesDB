"""VelesDB VectorStore implementation for LlamaIndex.

This module provides a LlamaIndex-compatible VectorStore that uses VelesDB
as the underlying vector database for storing and retrieving embeddings.

Node construction and streaming helpers live in a dedicated module:
- :mod:`llamaindex_velesdb.node_builder` — build_points, flush_in_batches, etc.
"""

from __future__ import annotations

import logging
from typing import Any, List, Optional

from llama_index.core.schema import BaseNode, NodeRelationship, RelatedNodeInfo, TextNode
from llama_index.core.vector_stores.types import (
    BasePydanticVectorStore,
    MetadataFilters,
    VectorStoreQueryResult,
)
from pydantic import ConfigDict, PrivateAttr

import velesdb

from llamaindex_velesdb.security import (
    DEFAULT_STORAGE_MODE,
    validate_path,
    validate_metric,
    validate_search_quality,
    validate_optional_storage_mode,
    validate_batch_size,
    validate_collection_name,
    validate_named_sparse_vector,
)
from velesdb_common.arguments import refuse_unknown_kwargs, require_count
from velesdb_common.collection_admin import CollectionAdminMixin, Setting
from velesdb_common.scores import metric_higher_is_better, to_similarity
from velesdb_common.ids import refuse_filtered_ids_without_field, stored_id
from velesdb_common.statements import quote_identifier
from llamaindex_velesdb._common import open_database as _open_database, point_id
from llamaindex_velesdb.filter_ops import metadata_filters_to_core_filter
from llamaindex_velesdb.node_builder import (
    build_points as _build_points,
    metadata_from_payload,
    node_from_payload,
    flush_in_batches as _flush_in_batches,
)
from llamaindex_velesdb.query_contract import designates_nothing, nodes_filter
from llamaindex_velesdb.search_ops import SearchOpsMixin
from llamaindex_velesdb.graph_ops import GraphOpsMixin
from llamaindex_velesdb.scroll_ops import (  # noqa: F401  # pylint: disable=unused-import
    ScrollOpsMixin,
    iter_points,
    # `_scroll_one_batch` is re-imported intentionally: tests
    # monkeypatch ``llamaindex_velesdb.vectorstore._scroll_one_batch``
    # to observe pagination, so the symbol must be bound at module
    # scope even though nothing in this file calls it directly.
    _scroll_one_batch,
)

# The constructor's named parameters; what is left of the model's fields is
# what LlamaIndex declares on every store and ``**kwargs`` may carry.
_OWN_PARAMETERS = {"path", "collection_name", "metric", "storage_mode", "search_quality"}
_SPARSE_VECTORS = ("sparse_vectors",)



def _delete_points(collection: velesdb.Collection, core_filter: Optional[dict]) -> None:
    """Delete the points ``core_filter`` selects (all of them for ``None``).

    The ids are read before anything is deleted, so the scan does not walk
    a collection that changes under it.
    """
    ids = [point["id"] for point in iter_points(collection, core_filter)]
    for start in range(0, len(ids), _REF_DOC_SCAN_BATCH):
        collection.delete(ids[start : start + _REF_DOC_SCAN_BATCH])


# Re-export for backward compatibility and discoverability.
__all__ = [
    "VelesDBVectorStore",
    "SearchOpsMixin",
    "GraphOpsMixin",
    "ScrollOpsMixin",
    "metadata_filters_to_core_filter",
]

logger = logging.getLogger(__name__)

# Page size for the delete(ref_doc_id) payload scan (VelesQL SELECT
# defaults to LIMIT 10, far too small for chunked documents).
_REF_DOC_SCAN_BATCH = 1000


def _check_dimension(info: dict, name: str, dimension: int) -> None:
    """Refuse a vector the stored collection cannot hold."""
    stored = info.get("dimension", 0)
    if stored == 0 and dimension > 0:
        raise ValueError(
            f"Collection '{name}' is metadata-only "
            f"(dimension=0) but requested dimension={dimension}. "
            f"Use a vector collection."
        )
    if stored not in (0, dimension):
        raise ValueError(
            f"Collection '{name}' exists with dimension "
            f"{stored}, but got vectors of dimension {dimension}. "
            f"Use a different collection name or matching dimension."
        )


def _vectors(points: list) -> list:
    """The dense vectors of a write's points, in order."""
    return [point["vector"] for point in points]


class VelesDBVectorStore(CollectionAdminMixin, SearchOpsMixin, GraphOpsMixin, ScrollOpsMixin, BasePydanticVectorStore):
    """VelesDB vector store for LlamaIndex.

    A high-performance vector store backed by VelesDB, designed for
    semantic search, RAG applications, and similarity matching.

    Example:
        >>> from llamaindex_velesdb import VelesDBVectorStore
        >>> from llama_index.core import (
        ...     SimpleDirectoryReader, StorageContext, VectorStoreIndex,
        ... )
        >>>
        >>> # Create vector store and wrap it in a StorageContext —
        >>> # from_documents() ignores a bare vector_store= keyword and
        >>> # would silently index into an in-memory store instead.
        >>> vector_store = VelesDBVectorStore(path="./velesdb_data")
        >>> storage_context = StorageContext.from_defaults(
        ...     vector_store=vector_store
        ... )
        >>>
        >>> # Build index from documents (chunks are written to VelesDB)
        >>> documents = SimpleDirectoryReader("data").load_data()
        >>> index = VectorStoreIndex.from_documents(
        ...     documents, storage_context=storage_context
        ... )
        >>>
        >>> # Query
        >>> query_engine = index.as_query_engine()
        >>> response = query_engine.query("What is VelesDB?")

    Attributes:
        path: Path to the VelesDB database directory.
        collection_name: Name of the collection to use.
        metric: Distance metric (cosine, euclidean, dot).
        storage_mode: Vector storage mode (full, sq8, binary, pq, rabitq) or alias (f32, int8, bit, product_quantization, product-quantization); ``None`` when none was asked.
    """

    stores_text: bool = True
    flat_metadata: bool = True

    path: str = "./velesdb_data"
    collection_name: str = "llamaindex"
    metric: str = "cosine"
    storage_mode: Optional[str] = None
    search_quality: Optional[str] = None

    _db: Optional[velesdb.Database] = PrivateAttr(default=None)
    _collection: Optional[velesdb.Collection] = PrivateAttr(default=None)
    # The drop count the handle was bound at (CollectionAdminMixin._bind).
    _bound_at_drops: int = PrivateAttr(default=0)
    _dimension: Optional[int] = PrivateAttr(default=None)
    _search_quality: Optional[str] = PrivateAttr(default=None)
    _config: Optional[velesdb.VelesConfigOptions] = PrivateAttr(default=None)
    _streaming: Optional[dict] = PrivateAttr(default=None)

    model_config = ConfigDict(arbitrary_types_allowed=True)

    def __init__(
        self,
        path: str = "./velesdb_data",
        collection_name: str = "llamaindex",
        metric: str = "cosine",
        storage_mode: Optional[str] = None,
        search_quality: Optional[str] = None,
        config: Optional[velesdb.VelesConfigOptions] = None,
        **kwargs: Any,
    ) -> None:
        """Initialize VelesDB vector store.

        Args:
            path: Path to VelesDB database directory.
            collection_name: Name of the collection.
            metric: Distance metric.
                - "cosine": Cosine similarity (default)
                - "euclidean": Euclidean distance (L2)
                - "dot": Dot product (inner product)
                - "hamming": Hamming distance (for binary vectors)
                - "jaccard": Jaccard similarity (for binary vectors)
            storage_mode: Storage mode — canonical name or alias
                (case-insensitive), or ``None`` (default): ask for none,
                open a stored collection whatever its mode and create a new
                one in ``"full"``. A mode given by name must be the stored
                collection's (``ValueError`` otherwise). Canonical names:

                - "full": Full f32 precision. Alias: "f32".
                - "sq8": 8-bit scalar quantization (4x memory reduction). Alias: "int8".
                - "binary": 1-bit binary quantization (32x memory reduction). Alias: "bit".
                - "pq": Product quantization (compression of 2 × dim / m, dim/4
                  at the default m = 8; best for large-scale datasets).
                  Aliases: "product_quantization", "product-quantization".
                - "rabitq": RaBitQ with scalar correction (32x compression, good recall).

                Examples: ``storage_mode="int8"`` is equivalent to ``storage_mode="sq8"``.
            search_quality: Optional default quality preset of the dense
                searches the engine tunes with one — :meth:`query` in the
                default mode (and what runs through it) and :meth:`query_ids`:
                ``"fast"``, ``"balanced"``, ``"accurate"``, ``"perfect"``,
                ``"autotune"``, ``"custom:N"``, ``"adaptive:MIN:MAX"``.
                ``None`` uses the built-in search. Per-call override:
                pass ``search_quality=`` to :meth:`query`. Not applied
                where the engine takes no preset: a dense + sparse search,
                :meth:`batch_query`, :meth:`multi_query_search`,
                :meth:`query_with_ef` (its own ``ef_search``), the text and
                hybrid modes.
            config: Optional :class:`velesdb.VelesConfigOptions` engine
                configuration, forwarded verbatim to ``velesdb.Database``
                when the connection is opened. ``None`` (default) keeps the
                engine defaults — the database is opened exactly as before.
            **kwargs: The fields LlamaIndex declares on every vector store
                (``stores_text``, ``flat_metadata``, ``is_embedding_query``).

        Raises:
            SecurityError: If any parameter fails validation.
            TypeError: If the removed ``server_url`` parameter is passed, or
                any keyword that is not a field of the store.
        """
        if "server_url" in kwargs:
            raise TypeError(
                "server_url has been removed: it was accepted but never "
                "used. VelesDBVectorStore always runs embedded (local "
                "files); to talk to a remote velesdb-server use its REST "
                "API instead."
            )
        refuse_unknown_kwargs(
            "VelesDBVectorStore", kwargs, set(type(self).model_fields) - _OWN_PARAMETERS
        )
        # Security: Validate all inputs
        validated_path = validate_path(path)
        validated_collection = validate_collection_name(collection_name)
        validated_metric = validate_metric(metric)
        validated_storage_mode = validate_optional_storage_mode(storage_mode)
        validated_quality: Optional[str] = None
        if search_quality is not None:
            validated_quality = validate_search_quality(search_quality)

        super().__init__(
            path=validated_path,
            storage_mode=validated_storage_mode,
            collection_name=validated_collection,
            metric=validated_metric,
            search_quality=validated_quality,
            **kwargs,
        )
        self._search_quality = validated_quality
        self._config = config

    # ------------------------------------------------------------------
    # Static / class helpers
    # ------------------------------------------------------------------

    @staticmethod
    def _metadata_from_payload(payload: dict) -> dict:
        """The node's metadata: the payload without the store's own fields."""
        return metadata_from_payload(payload)

    def _refuse_unselectable(self, node_ids: Optional[List[str]]) -> None:
        """Refuse ``node_ids`` that a filter would answer wrong.

        Node ids given with a filter, or to a search, select on the payload's
        ``node_id``; a point written outside the store has none, and is read
        under its point id (:func:`velesdb_common.ids.stored_id`). Such a
        selection is refused (:func:`velesdb_common.ids.refuse_filtered_ids_without_field`)
        rather than answered "nothing" for that id.
        """
        if node_ids:
            collection = self._open_existing_collection()
            if collection is not None:
                refuse_filtered_ids_without_field(collection, "node_id")

    @classmethod
    def _node_from_result(cls, result: dict) -> BaseNode:
        """Convert a VelesDB search result to the node it holds.

        The inverse of the write: the node LlamaIndex serialised
        (:func:`llamaindex_velesdb.node_builder.node_from_payload`) — its
        class, relationships, offsets, templates and excluded keys — with
        the stored text. A point without that serialisation (written by an
        earlier version, or by another client) is rebuilt as a ``TextNode``:
        ``text`` and ``node_id`` are its own, ``ref_doc_id`` is its source
        relationship again, and the rest of the payload is its metadata —
        so a node read back can be written again.
        """
        payload = result.get("payload", {})
        stored = node_from_payload(payload)
        if stored is not None:
            return stored
        text = payload.get("text", "")
        node_id = stored_id(result, "node_id")
        node = TextNode(text=text, id_=node_id, metadata=cls._metadata_from_payload(payload))
        ref_doc_id = payload.get("ref_doc_id")
        if ref_doc_id is not None:
            node.relationships[NodeRelationship.SOURCE] = RelatedNodeInfo(node_id=ref_doc_id)
        return node

    @classmethod
    def _result_to_parts(cls, result: dict) -> tuple[TextNode, float, str]:
        """Convert a VelesDB result into (node, score, node_id)."""
        node = cls._node_from_result(result)
        return node, result.get("score", 0.0), node.node_id

    def _metric_higher_is_better(self) -> bool:
        """Whether a raw single-metric score on this store is higher-is-closer.

        Read from velesdb-core through
        :func:`velesdb_common.scores.metric_higher_is_better`: ``True`` for
        cosine, dot and jaccard, ``False`` for the distances (euclidean,
        hamming).
        """
        return metric_higher_is_better(self.metric)

    def _build_query_result(
        self, results: list[dict], *, higher_is_better: bool
    ) -> VectorStoreQueryResult:
        """Build a VectorStoreQueryResult from raw VelesDB result dictionaries.

        LlamaIndex treats ``similarities`` as higher-is-better
        (``similarity_cutoff``, node postprocessors). Each caller states the
        direction of the scores it hands in, since it depends on the search
        that produced them, not only on the metric: the metric's own
        (:meth:`_metric_higher_is_better`) for a raw single-metric search, the
        strategy's for multi-query fusion, ``True`` for BM25 and rank-fused
        hybrid scores. A lower-is-better score is mapped to a bounded,
        monotonically decreasing similarity
        (:func:`velesdb_common.scores.to_similarity`); a higher-is-better one
        passes through unchanged.
        """
        nodes: List[TextNode] = []
        similarities: List[float] = []
        ids: List[str] = []

        for result in results:
            node, score, node_id = self._result_to_parts(result)
            nodes.append(node)
            similarities.append(to_similarity(score, higher_is_better))
            ids.append(node_id)

        return VectorStoreQueryResult(nodes=nodes, similarities=similarities, ids=ids)

    @classmethod
    def _metadata_filters_to_core_filter(cls, filters: Any) -> Optional[dict]:
        """Convert LlamaIndex MetadataFilters to VelesDB Core filter format."""
        return metadata_filters_to_core_filter(filters)

    # ------------------------------------------------------------------
    # Connection management
    # ------------------------------------------------------------------

    def _get_db(self) -> velesdb.Database:
        """Get or create the database connection."""
        if self._db is None:
            self._db = _open_database(self.path, self._config)
        return self._db

    def _persisted_settings(self) -> List[Setting]:
        """The settings a stored collection must have for this store."""
        return [("metric", "metric", self.metric), ("storage_mode", "storage_mode", self.storage_mode)]

    def _stored_collection(self, dimension: int) -> Optional[velesdb.Collection]:
        """The stored collection for vectors of ``dimension``, or ``None``.

        The way a vector search reaches the collection: it creates nothing,
        and refuses a vector the stored collection cannot hold.

        Raises:
            ValueError: If the collection is stored with another dimension,
                or with another metric than the store's.
        """
        collection = self._open_existing_collection()
        if collection is not None and self._dimension != dimension:
            _check_dimension(collection.info(), self.collection_name, dimension)
            self._dimension = dimension
        return collection

    def _forget_collection(self) -> None:
        """Let go of the handle and of the dimension read from it."""
        super()._forget_collection()
        self._dimension = None

    def _get_collection(self, dimension: int) -> velesdb.Collection:
        """The collection a write goes to: the stored one, or a new one.

        Only the write paths call this. A read goes through
        ``_stored_collection`` or ``_open_existing_collection`` and creates
        nothing.

        Args:
            dimension: Vector dimension of what is written.

        Returns:
            The VelesDB collection.

        Raises:
            ValueError: If the collection is stored with another dimension,
                or with another metric than the store's.
        """
        collection = self._stored_collection(dimension)
        if collection is None:
            collection = self._get_db().create_collection(
                self.collection_name,
                dimension=dimension,
                metric=self.metric,
                storage_mode=self.storage_mode or DEFAULT_STORAGE_MODE,
            )
            self._bind(collection)
            self._dimension = dimension
        return collection

    @property
    def client(self) -> velesdb.Database:
        """Return the VelesDB client."""
        return self._get_db()

    # ------------------------------------------------------------------
    # Write operations
    # ------------------------------------------------------------------

    def add(
        self,
        nodes: List[BaseNode],
        **add_kwargs: Any,
    ) -> List[str]:
        """Add nodes to the vector store.

        Args:
            nodes: List of nodes with embeddings to add.
            **add_kwargs: Additional arguments. ``sparse_vectors`` accepts a
                list aligned with *nodes*; each entry is a flat
                ``dict[int, float]`` or a named ``dict[str, dict[int, float]]``
                mapping (e.g. ``{"bge_m3": {0: 1.5}}``). A named mapping
                creates the named sparse index so it can later be queried with
                ``sparse_index_name="bge_m3"``.

        Returns:
            List of node IDs that were added.

        Raises:
            SecurityError: If parameters fail validation.
            ValueError: If a node has no embedding, if ``sparse_vectors`` is
                not one per node, or if a metadata key is a payload field
                the store writes itself.
        """
        refuse_unknown_kwargs("add", add_kwargs, _SPARSE_VECTORS)
        if not nodes:
            return []

        points = self._points_to_write(nodes, add_kwargs.get("sparse_vectors"))
        self._write_points(_vectors(points), lambda collection: collection.upsert(points))
        return [node.node_id for node in nodes]

    def _points_to_write(
        self, nodes: List[BaseNode], sparse_vectors: Optional[list] = None
    ) -> list:
        """Validate a write and build its points, before anything is stored."""
        validate_batch_size(len(nodes))
        for sv in sparse_vectors or ():
            validate_named_sparse_vector(sv)
        return _build_points(nodes, sparse_vectors)

    def delete(self, ref_doc_id: str, **delete_kwargs: Any) -> None:
        """Delete all nodes that belong to a reference document.

        Implements the LlamaIndex vector-store protocol as
        ``SimpleVectorStore`` does: every node whose ``ref_doc_id`` payload
        field matches is removed, so a document that was split into N chunks
        loses all N, and no other node is. A node whose id happens to be
        *ref_doc_id* stays, and so does a node written without a source
        document, which belongs to no document: ``delete_nodes([node_id])``
        removes it.

        Args:
            ref_doc_id: Reference document ID to delete.
            **delete_kwargs: None is read; any keyword is a ``TypeError``.
        """
        refuse_unknown_kwargs("delete", delete_kwargs)
        collection = self._open_existing_collection()
        if collection is None:
            return

        self._delete_nodes_of_ref_doc(collection, ref_doc_id)

    def _delete_nodes_of_ref_doc(
        self, collection: velesdb.Collection, ref_doc_id: str
    ) -> None:
        """Delete every node whose payload ``ref_doc_id`` matches."""
        # Parameter binding ($ref) keeps the user value out of the query text
        # entirely. It was a no-op on published wheels <= 1.18.0 (scalar-equality
        # bug); the velesdb floor in pyproject.toml is far above it. The only
        # interpolated token is collection_name, regex-validated at construction
        # and rendered as a quoted identifier (a hyphen is not one bare).
        query_str = (
            f"SELECT * FROM {quote_identifier(self.collection_name)} "  # nosec B608
            f"WHERE ref_doc_id = $ref LIMIT {_REF_DOC_SCAN_BATCH}"
        )
        while True:
            rows = collection.query(query_str, {"ref": ref_doc_id})
            if rows:
                collection.delete([row["id"] for row in rows])
            if len(rows) < _REF_DOC_SCAN_BATCH:
                break

    def delete_nodes(
        self,
        node_ids: Optional[List[str]] = None,
        filters: Optional[MetadataFilters] = None,
        **delete_kwargs: Any,
    ) -> None:
        """Delete the stored nodes a caller designates.

        Implements the LlamaIndex vector-store protocol
        (``VectorStoreIndex.delete_nodes`` calls it).

        Args:
            node_ids: LlamaIndex node ids. An id that is not stored is not
                an error; an empty list designates nothing.
            filters: Metadata filters, with the meaning they have in
                :meth:`query`. With ``node_ids``, both restrict the deletion.
            **delete_kwargs: None is read; any keyword is a ``TypeError``.

        Raises:
            ValueError: If the call designates every node — neither
                argument given, or filters that restrict nothing.
                :meth:`clear` is the call that empties the store.
        """
        refuse_unknown_kwargs("delete_nodes", delete_kwargs)
        core_filter = nodes_filter(filters, node_ids)
        if core_filter is None and node_ids is None:
            raise ValueError(
                "delete_nodes needs node_ids, or filters that restrict something; "
                "clear() deletes every node"
            )
        collection = self._open_existing_collection()
        if collection is None or designates_nothing(node_ids):
            return
        if filters is None:
            collection.delete([point_id(node_id) for node_id in node_ids])
            return
        self._refuse_unselectable(node_ids)
        _delete_points(collection, core_filter)

    def clear(self) -> None:
        """Delete every node, keeping the collection.

        The collection stays, with its dimension, metric and storage mode:
        the store takes new nodes right after. Implements the LlamaIndex
        vector-store protocol (``VectorMemory.reset`` calls it).
        """
        collection = self._open_existing_collection()
        if collection is not None:
            _delete_points(collection, None)

    def add_bulk(self, nodes: List[BaseNode], **add_kwargs: Any) -> List[str]:
        """Bulk insert optimized for large batches.

        The bulk path writes dense vectors and payloads only: nodes that
        carry sparse vectors go through :meth:`add`.

        Args:
            nodes: List of nodes with embeddings to add.
            **add_kwargs: None is read; any keyword is a ``TypeError``.

        Raises:
            SecurityError: If batch size exceeds limit.
        """
        refuse_unknown_kwargs("add_bulk", add_kwargs)
        if not nodes:
            return []

        points = self._points_to_write(nodes)
        self._write_points(
            _vectors(points), lambda collection: collection.upsert_bulk(points)
        )
        return [node.node_id for node in nodes]

    def stream_insert(
        self,
        nodes: List[BaseNode],
        **kwargs: Any,
    ) -> int:
        """Insert nodes via streaming channel with backpressure.

        Args:
            nodes: List of nodes with embeddings to insert.
            **kwargs: ``sparse_vectors``, one per node, as for :meth:`add`.
                Any other keyword is a ``TypeError``.

        Returns:
            Number of points inserted.

        Raises:
            SecurityError: If parameters fail validation.
            RuntimeError: Streaming is not configured and the collection
                does not exist yet (call :meth:`enable_streaming` first);
                nothing is created.
        """
        refuse_unknown_kwargs("stream_insert", kwargs, _SPARSE_VECTORS)
        if not nodes:
            return 0

        points = self._points_to_write(nodes, kwargs.get("sparse_vectors"))
        self._refuse_unconfigured_streaming()
        self._write_points(
            _vectors(points),
            lambda collection: self._with_streaming(collection).stream_insert(points),
        )
        return len(points)

    def add_streaming(
        self,
        nodes: List[BaseNode],
        batch_size: int = 100,
        **add_kwargs: Any,
    ) -> List[str]:
        """Add nodes using streaming insertion for optimal bulk loading.

        Uses VelesDB's stream_insert for better throughput on large datasets.
        Nodes are batched and sent through the streaming ingestion channel
        with built-in backpressure.

        Args:
            nodes: List of nodes with embeddings to add.
            batch_size: Number of points per streaming batch. Defaults to 100.
            **add_kwargs: ``sparse_vectors``, one per node, as for
                :meth:`add`. Any other keyword is a ``TypeError``.

        Returns:
            List of node IDs that were added.

        Raises:
            SecurityError: If parameters fail validation.
            ValueError: If nodes lack embeddings.
            TypeError, ValueError: ``batch_size`` is not a whole number of
                at least 1.
            RuntimeError: Streaming is not configured and the collection
                does not exist yet (call :meth:`enable_streaming` first).

        Every check comes before the first side effect: a refused call
        creates no collection.
        """
        refuse_unknown_kwargs("add_streaming", add_kwargs, _SPARSE_VECTORS)
        require_count("batch_size", batch_size)
        if not nodes:
            return []

        points = self._points_to_write(nodes, add_kwargs.get("sparse_vectors"))
        self._refuse_unconfigured_streaming()
        self._write_points(
            _vectors(points),
            lambda collection: _flush_in_batches(
                self._with_streaming(collection), points, batch_size
            ),
        )
        return [node.node_id for node in nodes]

    # ------------------------------------------------------------------
    # Read / utility operations
    # ------------------------------------------------------------------

    def get_nodes(
        self,
        node_ids: Optional[List[str]] = None,
        filters: Optional[MetadataFilters] = None,
    ) -> List[TextNode]:
        """Retrieve stored nodes by id, by metadata filter, or by both.

        Args:
            node_ids: LlamaIndex node ids. Alone, they are looked up as
                points (``point_id`` gives the point of a node id, as on
                the insertion path in ``node_builder``).
            filters: Metadata filters, with the meaning they have in
                :meth:`query`. With ``node_ids``, both restrict the answer;
                an empty ``node_ids`` list designates nothing.

        For callers that already hold the integer point IDs (e.g. graph
        traversals), :meth:`get_nodes_by_int_ids` takes them as they are.

        Raises:
            ValueError: If neither ``node_ids`` nor ``filters`` is given.
        """
        if node_ids is None and filters is None:
            raise ValueError("get_nodes needs node_ids or filters")
        if designates_nothing(node_ids):
            return []
        if filters is None:
            return self.get_nodes_by_int_ids([point_id(nid) for nid in node_ids])
        collection = self._open_existing_collection()
        if collection is None:
            return []
        self._refuse_unselectable(node_ids)
        selected = iter_points(collection, nodes_filter(filters, node_ids))
        return [self._node_from_result(point) for point in selected]

    def get_nodes_by_int_ids(self, int_ids: List[int]) -> List[TextNode]:
        """Retrieve nodes by their VelesDB **internal integer point IDs**.

        Use this when callers already hold the int IDs that VelesDB
        stores (e.g. IDs produced by ``point_id`` during insertion, or IDs
        returned from a graph traversal). :meth:`get_nodes` takes node id
        strings; the decimal of a point id is the node id of that point.
        """
        collection = self._open_existing_collection() if int_ids else None
        if collection is None:
            return []
        points = collection.get(int_ids)
        return [self._node_from_result(pt) for pt in points if pt]

    def get_collection_info(self) -> dict:
        """Get collection configuration information."""
        collection = self._open_existing_collection()
        if collection is None:
            return {
                "name": self.collection_name,
                "dimension": 0,
                "metric": self.metric,
                "point_count": 0,
            }
        return collection.info()

    def flush(self) -> None:
        """Flush all pending changes to disk."""
        collection = self._open_existing_collection()
        if collection is not None:
            collection.flush()

    def is_empty(self) -> bool:
        """Check if the collection is empty."""
        collection = self._open_existing_collection()
        return collection is None or collection.is_empty()

