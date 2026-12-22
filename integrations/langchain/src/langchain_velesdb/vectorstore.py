"""VelesDB VectorStore implementation for LangChain.

This module provides a LangChain-compatible VectorStore that uses VelesDB
as the underlying vector database for storing and retrieving embeddings.

Search and query operations are implemented in focused mixin modules:
- :mod:`langchain_velesdb.search_ops` — vector/hybrid/text/batch/multi-query search
- :mod:`langchain_velesdb.multi_query_ops` — batch and multi-query search
- :mod:`langchain_velesdb.graph_ops` — VelesQL and MATCH query operations
- :mod:`langchain_velesdb.scroll_ops` — cursor-paginated scroll iteration

Point construction and streaming helpers live in:
- :mod:`langchain_velesdb.point_builder` — build_point, flush_stream_batches
"""

from __future__ import annotations

import logging
import uuid
import time
from typing import Any, Iterable, List, Optional, Type

from langchain_core.documents import Document
from langchain_core.embeddings import Embeddings
from langchain_core.vectorstores import VectorStore

import velesdb

from langchain_velesdb.security import (
    DEFAULT_STORAGE_MODE,
    validate_path,
    validate_search_quality,
    validate_text,
    validate_metric,
    validate_optional_storage_mode,
    validate_batch_size,
    validate_collection_name,
    validate_named_sparse_vector,
)
from velesdb_common.arguments import refuse_unknown_kwargs, require_count, require_one_per_item
from velesdb_common.collection_admin import CollectionAdminMixin, Setting
from velesdb_common.ids import point_id as _point_id
from velesdb_common.ids import stable_hash_id as _stable_hash_id
from langchain_velesdb._common import (
    ID_FIELD as _ID_FIELD,
    open_database as _open_database,
    result_to_doc as _result_to_doc,
)
from langchain_velesdb.point_builder import build_point as _build_point, flush_stream_batches as _flush_stream_batches
from langchain_velesdb.point_builder import refuse_payload_fields as _refuse_payload_fields
from langchain_velesdb.search_ops import SearchOpsMixin
from langchain_velesdb.graph_ops import GraphOpsMixin
from langchain_velesdb.scroll_ops import (  # noqa: F401  # pylint: disable=unused-import
    ScrollOpsMixin,
    # `_scroll_one_batch` is re-imported intentionally: tests
    # monkeypatch ``langchain_velesdb.vectorstore._scroll_one_batch``
    # to observe pagination, so the symbol must be bound at module
    # scope even though nothing in this file calls it directly.
    _scroll_one_batch,
)

logger = logging.getLogger(__name__)


class VelesDBVectorStore(CollectionAdminMixin, SearchOpsMixin, GraphOpsMixin, ScrollOpsMixin, VectorStore):
    """VelesDB vector store for LangChain.

    A high-performance vector store backed by VelesDB, designed for
    semantic search, RAG applications, and similarity matching.

    Example:
        >>> from langchain_velesdb import VelesDBVectorStore
        >>> from langchain_openai import OpenAIEmbeddings
        >>>
        >>> vectorstore = VelesDBVectorStore(
        ...     path="./my_vectors",
        ...     collection_name="documents",
        ...     embedding=OpenAIEmbeddings()
        ... )
        >>> vectorstore.add_texts(["Hello", "World"])
        >>> results = vectorstore.similarity_search("greeting", k=1)

    Attributes:
        path: Path to the VelesDB database directory.
        collection_name: Name of the collection to use.
        embedding: Embedding model for vectorizing text.
    """

    def __init__(
        self,
        embedding: Embeddings,
        path: str = "./velesdb_data",
        collection_name: str = "langchain",
        metric: str = "cosine",
        storage_mode: Optional[str] = None,
        search_quality: Optional[str] = None,
        config: Optional[velesdb.VelesConfigOptions] = None,
        **kwargs: Any,
    ) -> None:
        """Initialize VelesDB vector store.

        Args:
            embedding: Embedding model to use for vectorizing text.
            path: Path to VelesDB database directory. Defaults to "./velesdb_data".
            collection_name: Name of the collection. Defaults to "langchain".
            metric: Distance metric. Defaults to "cosine".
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

                Examples: ``storage_mode="f32"`` is equivalent to ``storage_mode="full"``.
            search_quality: Optional default quality preset for all similarity
                searches: ``"fast"``, ``"balanced"``, ``"accurate"``,
                ``"perfect"``, ``"autotune"``, ``"custom:N"``,
                ``"adaptive:MIN:MAX"``. ``None`` uses the built-in search.
                Per-call override: pass ``search_quality=`` to
                :meth:`similarity_search_with_score`.
            config: Optional :class:`velesdb.VelesConfigOptions` engine
                configuration, forwarded verbatim to ``velesdb.Database``
                when the connection is opened. ``None`` (default) keeps the
                engine defaults — the database is opened exactly as before.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Raises:
            SecurityError: If any parameter fails validation.
            TypeError: If the removed ``server_url`` parameter is passed.
        """
        if "server_url" in kwargs:
            raise TypeError(
                "server_url has been removed: it was accepted but never "
                "used. VelesDBVectorStore always runs embedded (local "
                "files); to talk to a remote velesdb-server use its REST "
                "API instead."
            )
        refuse_unknown_kwargs("VelesDBVectorStore", kwargs)
        self._path = validate_path(path)
        self._collection_name = validate_collection_name(collection_name)
        self._metric = validate_metric(metric)
        self._storage_mode = validate_optional_storage_mode(storage_mode)
        self._search_quality: Optional[str] = None
        if search_quality is not None:
            self._search_quality = validate_search_quality(search_quality)

        self._embedding = embedding
        self._config = config
        self._db: Optional[velesdb.Database] = None
        self._collection: Optional[velesdb.Collection] = None
        self._streaming: Optional[dict] = None

    @property
    def collection_name(self) -> str:
        """Return the collection name (satisfies CollectionAdminMixin contract)."""
        return self._collection_name

    @property
    def embeddings(self) -> Embeddings:
        """Return the embedding model."""
        return self._embedding

    def _get_db(self) -> velesdb.Database:
        """Get or create the database connection."""
        if self._db is None:
            self._db = _open_database(self._path, self._config)
        return self._db

    @property
    def client(self) -> velesdb.Database:
        """The ``velesdb.Database`` this store reads and writes.

        For what the store does not wrap, such as creating the graph
        collection a ``GraphRetriever`` in native mode expands through. It
        is the store's own handle: a database can be open once per process.
        """
        return self._get_db()

    def _get_collection(self, dimension: int) -> velesdb.Collection:
        """The collection a write goes to: the stored one, or a new one.

        Only the write paths call this. A read goes through
        ``_open_existing_collection`` and creates nothing.

        Args:
            dimension: Vector dimension for a collection created here.

        Returns:
            The VelesDB collection.
        """
        collection = self._open_existing_collection()
        if collection is None:
            collection = self._get_db().create_collection(
                self._collection_name,
                dimension=dimension,
                metric=self._metric,
                storage_mode=self._storage_mode or DEFAULT_STORAGE_MODE,
            )
            self._bind(collection)
        return collection

    def _persisted_settings(self) -> List[Setting]:
        """The settings a stored collection must have for this store."""
        return [("metric", "metric", self._metric), ("storage_mode", "storage_mode", self._storage_mode)]

    @staticmethod
    def _to_point_id(id_str: str) -> int:
        """The point a document id is stored under: the integrations' one
        rule, :func:`velesdb_common.ids.point_id`."""
        return _point_id(id_str)

    def _generate_auto_id(self) -> tuple[str, int]:
        """Generate a process-independent document id and matching point id."""
        if hasattr(uuid, "uuid7"):
            token = str(uuid.uuid7())
        else:
            token = f"{time.time_ns()}-{uuid.uuid4()}"
        point_id = _stable_hash_id(token)
        return str(point_id), point_id

    def _validate_texts_and_sparse(
        self,
        texts_list: List[str],
        sparse_vectors: Optional[List[dict]] = None,
        **per_text: Optional[list],
    ) -> None:
        """Validate a write before anything is embedded or stored.

        Batch size, text content, sparse vectors, metadata keys (none may be
        a payload field the store writes itself), and that every per-text
        list (``sparse_vectors`` and the ``per_text`` ones: ``metadatas``,
        ``ids``, ``embeddings``) has one entry per text.
        """
        validate_batch_size(len(texts_list))
        require_one_per_item(
            "text", len(texts_list), sparse_vectors=sparse_vectors, **per_text
        )
        for text in texts_list:
            validate_text(text)
        for sv in sparse_vectors or ():
            validate_named_sparse_vector(sv)
        for metadata in per_text.get("metadatas") or ():
            _refuse_payload_fields(metadata)

    def _texts_to_points(
        self,
        texts_list: List[str],
        embeddings: List[List[float]],
        metadatas: Optional[List[dict]] = None,
        ids: Optional[List[str]] = None,
        sparse_vectors: Optional[List[dict]] = None,
    ) -> tuple[List[str], list]:
        """Convert texts and embeddings into (result_ids, points) lists."""
        result_ids: List[str] = []
        points: list = []
        for i, (text, embedding) in enumerate(zip(texts_list, embeddings)):
            doc_id, int_id = self._resolve_point_id(ids, i)
            result_ids.append(doc_id)
            sv = sparse_vectors[i] if sparse_vectors is not None else None
            meta = metadatas[i] if metadatas is not None else None
            points.append(
                _build_point(
                    int_id, text, embedding, metadata=meta, sparse_vector=sv, doc_id=doc_id
                )
            )
        return result_ids, points

    def _resolve_point_id(
        self, ids: Optional[List[str]], index: int
    ) -> tuple[str, int]:
        """Return (doc_id, int_id) from explicit ids or auto-generate.

        An entry of ``ids`` that is ``None`` is no id: LangChain's
        ``add_documents`` passes one for each ``Document`` without an ``id``,
        and gets a generated one back in its place, as its own stores do.
        """
        if ids is not None and ids[index] is not None:
            doc_id = ids[index]
            return doc_id, self._to_point_id(doc_id)
        return self._generate_auto_id()

    def _to_document(self, result: dict) -> Document:
        """Convert a VelesDB search result into a LangChain Document."""
        return _result_to_doc(result)

    def add_texts(
        self,
        texts: Iterable[str],
        metadatas: Optional[List[dict]] = None,
        ids: Optional[List[str]] = None,
        sparse_vectors: Optional[List[dict]] = None,
        **kwargs: Any,
    ) -> List[str]:
        """Add texts to the vector store.

        Args:
            texts: Iterable of strings to add.
            metadatas: Optional list of metadata dicts for each text.
            ids: Optional list of IDs for each text.
            sparse_vectors: Optional list of sparse vector dicts for hybrid
                dense+sparse search. Each dict maps int term IDs to float
                weights, e.g. ``{0: 1.5, 3: 0.8}``. A named mapping
                ``{"bge_m3": {0: 1.5}}`` creates the named sparse index
                ``bge_m3`` so it can later be queried with
                ``sparse_index_name="bge_m3"``.
            **kwargs: ``batch_size`` is accepted, because LangChain's
                indexing API passes it to ``add_documents``; the engine
                does its own batching. Any other keyword is a ``TypeError``.

        Returns:
            List of IDs for the added texts.

        Raises:
            ValueError: If ``metadatas``, ``ids`` or ``sparse_vectors`` does
                not have exactly one entry per text.
        """
        refuse_unknown_kwargs("add_texts", kwargs, ("batch_size",))
        texts_list = list(texts)
        if not texts_list:
            return []

        self._validate_texts_and_sparse(
            texts_list, sparse_vectors, metadatas=metadatas, ids=ids
        )

        embeddings = self._embedding.embed_documents(texts_list)
        result_ids, points = self._texts_to_points(
            texts_list, embeddings, metadatas, ids, sparse_vectors,
        )

        self._write_points(embeddings, lambda collection: collection.upsert(points))
        return result_ids

    def delete(self, ids: Optional[List[str]] = None, **kwargs: Any) -> Optional[bool]:
        """Delete documents by ID.

        Args:
            ids: List of document IDs to delete. Required: ``None`` would be
                "delete everything" in LangChain's contract, and this store
                does not do that implicitly.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            True if deletion was successful, False if no collection exists,
            None if ``ids`` is empty.

        Raises:
            ValueError: ``ids`` is ``None``; the message names the call that
                removes every document.
        """
        refuse_unknown_kwargs("delete", kwargs)
        if ids is None:
            raise ValueError(
                "delete() needs the ids to delete; it does not delete everything "
                "implicitly. To remove every document, drop the collection with "
                "store.delete_collection(): the next write creates it again."
            )
        if not ids:
            return None

        collection = self._open_existing_collection()
        if collection is None:
            return False

        int_ids = [self._to_point_id(id_str) for id_str in ids]
        collection.delete(int_ids)
        return True

    @classmethod
    def from_texts(
        cls: Type["VelesDBVectorStore"],
        texts: List[str],
        embedding: Embeddings,
        metadatas: Optional[List[dict]] = None,
        path: str = "./velesdb_data",
        collection_name: str = "langchain",
        metric: str = "cosine",
        **kwargs: Any,
    ) -> "VelesDBVectorStore":
        """Create a VelesDBVectorStore from a list of texts.

        Args:
            texts: List of texts to add.
            embedding: Embedding model to use.
            metadatas: Optional list of metadata dicts.
            path: Path to database directory.
            collection_name: Name of the collection.
            metric: Distance metric.
            **kwargs: Additional constructor arguments (e.g. ``config=``
                for a :class:`velesdb.VelesConfigOptions` engine
                configuration), forwarded to :meth:`__init__`.

        Returns:
            VelesDBVectorStore instance with texts added.
        """
        # `ids` belongs to add_texts, not the constructor: pop it out of kwargs
        # so caller-supplied ids are actually assigned to the points (LangChain
        # contract) instead of being silently swallowed by **kwargs.
        ids = kwargs.pop("ids", None)
        vectorstore = cls(
            embedding=embedding,
            path=path,
            collection_name=collection_name,
            metric=metric,
            **kwargs,
        )
        vectorstore.add_texts(texts, metadatas=metadatas, ids=ids)
        return vectorstore

    def as_retriever(self, **kwargs: Any):
        """Return a retriever for this vector store.

        Args:
            **kwargs: Arguments passed to VectorStoreRetriever.

        Returns:
            VectorStoreRetriever instance.
        """
        from langchain_core.vectorstores import VectorStoreRetriever

        search_kwargs = kwargs.pop("search_kwargs", {})
        if "k" not in search_kwargs:
            search_kwargs["k"] = 4

        return VectorStoreRetriever(
            vectorstore=self,
            search_kwargs=search_kwargs,
            **kwargs,
        )

    def add_texts_bulk(
        self,
        texts: Iterable[str],
        metadatas: Optional[List[dict]] = None,
        ids: Optional[List[str]] = None,
        **kwargs: Any,
    ) -> List[str]:
        """Bulk insert optimized for large batches.

        Faster than regular add_texts() for large batches.

        Args:
            texts: Iterable of strings to add.
            metadatas: Optional list of metadata dicts.
            ids: Optional list of IDs.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of IDs for the added texts.
        """
        refuse_unknown_kwargs("add_texts_bulk", kwargs)
        texts_list = list(texts)
        if not texts_list:
            return []

        self._validate_texts_and_sparse(texts_list, metadatas=metadatas, ids=ids)
        embeddings = self._embedding.embed_documents(texts_list)
        result_ids, points = self._texts_to_points(texts_list, embeddings, metadatas, ids)
        self._write_points(embeddings, lambda collection: collection.upsert_bulk(points))
        return result_ids

    def get_by_ids(self, ids: List[str], **kwargs: Any) -> List[Document]:
        """Retrieve documents by their IDs.

        Args:
            ids: List of document IDs to retrieve.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            The Documents found, each with its ``id`` set, in the order of
            ``ids``; an id that names no stored point is left out. A point
            written before the store kept document ids is returned under
            the id it was asked for.
        """
        refuse_unknown_kwargs("get_by_ids", kwargs)
        collection = self._open_existing_collection() if ids else None
        if collection is None:
            return []

        points = collection.get([self._to_point_id(id_str) for id_str in ids])
        documents = []
        for asked, point in zip(ids, points):
            if point is None:
                continue
            document = self._to_document(point)
            if _ID_FIELD not in (point.get("payload") or {}):
                document.id = str(asked)
            documents.append(document)
        return documents

    def get_collection_info(self) -> dict:
        """Get collection configuration information.

        Returns:
            Dict with name, dimension, metric, storage_mode, point_count.
        """
        collection = self._open_existing_collection()
        if collection is None:
            return {
                "name": self._collection_name,
                "dimension": 0,
                "metric": self._metric,
                "point_count": 0,
            }

        return collection.info()

    def flush(self) -> None:
        """Flush all pending changes to disk."""
        collection = self._open_existing_collection()
        if collection is not None:
            collection.flush()

    def is_empty(self) -> bool:
        """Check if the collection is empty.

        Returns:
            True if empty, False otherwise.
        """
        collection = self._open_existing_collection()
        return collection is None or collection.is_empty()

    def stream_insert(
        self,
        texts: Iterable[str],
        metadatas: Optional[List[dict]] = None,
        sparse_vectors: Optional[List[dict]] = None,
        ids: Optional[List[str]] = None,
        **kwargs: Any,
    ) -> int:
        """Insert texts via streaming channel with backpressure.

        Args:
            texts: Texts to insert.
            metadatas: Optional metadata dicts.
            sparse_vectors: Optional sparse vector dicts.
            ids: Optional string IDs.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Number of points inserted.

        Raises:
            RuntimeError: Streaming is not configured and the collection
                does not exist yet (call :meth:`enable_streaming` first);
                nothing is embedded or created.
        """
        refuse_unknown_kwargs("stream_insert", kwargs)
        texts_list = list(texts)
        if not texts_list:
            return 0

        self._validate_texts_and_sparse(
            texts_list, sparse_vectors, metadatas=metadatas, ids=ids
        )
        # Before the embedding: a refused call embeds nothing.
        self._refuse_unconfigured_streaming()

        embeddings = self._embedding.embed_documents(texts_list)
        _result_ids, points = self._texts_to_points(
            texts_list, embeddings, metadatas, ids, sparse_vectors,
        )

        self._write_points(
            embeddings,
            lambda collection: self._with_streaming(collection).stream_insert(points),
        )
        return len(points)

    def add_texts_streaming(
        self,
        texts: Iterable[str],
        metadatas: Optional[List[dict]] = None,
        embeddings: Optional[List[List[float]]] = None,
        ids: Optional[List[str]] = None,
        batch_size: int = 100,
        **kwargs: Any,
    ) -> List[str]:
        """Add texts using streaming insertion for optimal bulk loading.

        Uses VelesDB's stream_insert for better throughput on large datasets.
        Texts are batched and sent through the streaming ingestion channel
        with built-in backpressure.

        Args:
            texts: Iterable of strings to add.
            metadatas: Optional list of metadata dicts for each text.
            embeddings: Optional pre-computed embeddings. If not provided,
                embeddings are generated via the configured embedding model.
            ids: Optional list of IDs for each text.
            batch_size: Number of points per streaming batch. Defaults to 100.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of IDs for the added texts.

        Raises:
            SecurityError: If parameters fail validation.
            TypeError, ValueError: ``batch_size`` is not a whole number of
                at least 1.
            RuntimeError: Streaming is not configured and the collection
                does not exist yet (call :meth:`enable_streaming` first).

        Every check comes before the first side effect: a refused call
        embeds nothing and creates no collection.
        """
        refuse_unknown_kwargs("add_texts_streaming", kwargs)
        require_count("batch_size", batch_size)
        texts_list = list(texts)
        if not texts_list:
            return []

        self._validate_texts_and_sparse(
            texts_list, metadatas=metadatas, ids=ids, embeddings=embeddings
        )
        # Before the embedding: a refused call embeds nothing.
        self._refuse_unconfigured_streaming()

        if embeddings is None:
            embeddings = self._embedding.embed_documents(texts_list)

        result_ids, points = self._texts_to_points(texts_list, embeddings, metadatas, ids)

        self._write_points(
            embeddings,
            lambda collection: _flush_stream_batches(
                self._with_streaming(collection), points, batch_size
            ),
        )

        return result_ids


# Re-export mixin symbols so ``from langchain_velesdb.vectorstore import X``
# continues to work for any code that imported them from this module directly.
__all__ = [
    "VelesDBVectorStore",
    "SearchOpsMixin",
    "GraphOpsMixin",
    "ScrollOpsMixin",
]
