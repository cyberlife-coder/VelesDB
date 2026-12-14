"""Haystack 2.x DocumentStore backed by VelesDB.

Implements the Haystack ``DocumentStore`` protocol so VelesDB can be used
as the vector backend in any Haystack 2.x indexing or retrieval pipeline.
"""
from __future__ import annotations

import logging
import math
from typing import Any, Callable, Dict, List, Optional

from haystack import default_from_dict, default_to_dict
from haystack.dataclasses import Document
from haystack.document_stores.errors import DuplicateDocumentError
from haystack.document_stores.types import DuplicatePolicy

import velesdb
from haystack_velesdb.document_fields import (
    BLOB_FIELD,
    blob_from_payload,
    blob_payload,
    embedding_of,
    fill_embeddings,
    refuse_unstorable_fields,
    sparse_embedding_of,
    sparse_vector_of,
)
from haystack_velesdb.filters import translate_filters
from velesdb_common.arguments import (
    in_batches,
    refuse_vectors_on_metadata_only,
    require_count,
    require_one_per_item,
)
from velesdb_common.collection_admin import CollectionAdminMixin, Setting
from velesdb_common.database import open_database
from velesdb_common.payload import merge_metadata
from velesdb_common.fusion import optional_fusion_strategy
from velesdb_common.filters import fields_read
from velesdb_common.ids import point_id, refuse_filtered_ids_without_field, stored_id
from velesdb_common.scores import (
    fused_higher_is_better,
    score_to_similarity,
    to_similarity,
)
from velesdb_common.security import (
    validate_collection_name,
    validate_metric,
    validate_named_sparse_vector,
    validate_path,
    validate_sparse_vector,
)

logger = logging.getLogger(__name__)

__all__ = ["VelesDBDocumentStore"]

_DEFAULT_COLLECTION = "haystack_documents"
_DEFAULT_DIMENSION = 768
_DEFAULT_METRIC = "cosine"
_DEFAULT_SCROLL_LIMIT = 10_000
# Reserved keys stored by this integration in the VelesDB payload.
_RESERVED_PAYLOAD_KEYS = frozenset({"_doc_id", "content", BLOB_FIELD})


def _doc_payload(doc: Document) -> dict:
    """The payload of *doc*: the store's own fields, and the meta whole.

    The store's own fields are ``_doc_id``, ``content`` and, when the
    document has a ``blob``, :data:`~haystack_velesdb.document_fields.BLOB_FIELD`.

    Raises:
        ValueError: If a ``meta`` key is one of the store's payload fields
            (``_doc_id``, ``content``, ``_blob``) — the one rule of
            :func:`velesdb_common.payload.merge_metadata`, shared with the
            LangChain and LlamaIndex stores. It used to be dropped.
    """
    fields: dict = {"_doc_id": doc.id}
    if doc.content is not None:
        fields["content"] = doc.content
    if doc.blob is not None:
        fields[BLOB_FIELD] = blob_payload(doc.blob)
    return merge_metadata(fields, doc.meta, reserved=_RESERVED_PAYLOAD_KEYS)


def _doc_to_point(doc: Document, sparse_vector: Optional[dict] = None) -> dict:
    """Convert a Haystack Document to a VelesDB point dict.

    The payload is :func:`_doc_payload`: ``_doc_id`` and ``content`` from
    the document's own fields, and its ``meta`` whole.

    When *sparse_vector* is given (a flat ``dict[int, float]`` or a named
    ``dict[str, dict[int, float]]`` mapping) it is attached so the upsert
    creates the matching sparse index for hybrid retrieval.
    """
    point: dict = {"id": point_id(doc.id), "payload": _doc_payload(doc)}
    if doc.embedding is not None:
        point["vector"] = list(doc.embedding)
    if sparse_vector is not None:
        point["sparse_vector"] = sparse_vector
    return point


#: The divisor Haystack's stores apply to an inner product before ``expit``
#: (``haystack.document_stores.in_memory``): the same raw score reads the
#: same scaled score here as there.
DOT_PRODUCT_SCALING_FACTOR = 100


def _scaled_dot(raw: float) -> float:
    """``expit(raw / DOT_PRODUCT_SCALING_FACTOR)``, without overflow."""
    scaled = raw / DOT_PRODUCT_SCALING_FACTOR
    if scaled >= 0.0:
        return 1.0 / (1.0 + math.exp(-scaled))
    grown = math.exp(scaled)
    return grown / (1.0 + grown)


#: metric -> the ``scale_score`` function of the similarities that are not
#: already in ``[0, 1]``. A distance goes through ``score_to_similarity``.
_SCALED_BY_METRIC: Dict[str, Callable[[float], float]] = {
    "cosine": lambda raw: (raw + 1.0) / 2.0,
    "dot": _scaled_dot,
}


def _doc_score(
    raw: Optional[float],
    *,
    scale_score: bool,
    metric: str,
    higher_is_better: Optional[bool],
) -> Optional[float]:
    """The ``Document.score`` of a VelesDB result score.

    A fused score (``higher_is_better`` given, as core states it for the
    strategy and metric) is always made higher-is-closer: Haystack ranks and
    joins documents by descending score. A plain search score is scaled to
    ``[0, 1]`` when *scale_score* is set, each metric by a function that
    keeps the order: cosine from ``[-1, 1]`` linearly, a euclidean or hamming
    distance ``d`` to ``1 / (1 + d)``, an inner product ``s`` to
    ``expit(s / 100)`` as Haystack's own stores do, Jaccard as it is.
    """
    if raw is None:
        return None
    if higher_is_better is not None:
        return to_similarity(raw, higher_is_better)
    if not scale_score:
        return raw
    scale = _SCALED_BY_METRIC.get(metric)
    return scale(raw) if scale is not None else score_to_similarity(metric, raw)


def _result_to_doc(
    result: dict,
    *,
    scale_score: bool = False,
    metric: str = "cosine",
    higher_is_better: Optional[bool] = None,
    embedding: Optional[List[float]] = None,
) -> Document:
    """Convert a VelesDB search or scroll result to a Haystack Document.

    *embedding* is the document's, when the caller read it (a search result
    carries no vector); the ``blob`` is decoded from the payload.

    The document id is the payload's ``_doc_id``, which every point written
    by :meth:`VelesDBDocumentStore.write_documents` carries. A point without
    it was written by another path (the binding's ``upsert``, a REST client,
    a migration): its id is the decimal of its point id, the string
    :func:`velesdb_common.ids.point_id` reads back as that same point, so
    :meth:`delete_documents` and a rewrite reach it.
    """
    payload = result.get("payload") or {}
    doc_id = stored_id(result, "_doc_id")
    content = payload.get("content")
    meta = {k: v for k, v in payload.items() if k not in _RESERVED_PAYLOAD_KEYS}
    score = _doc_score(
        result.get("score"),
        scale_score=scale_score,
        metric=metric,
        higher_is_better=higher_is_better,
    )
    return Document(
        id=doc_id,
        content=content,
        meta=meta,
        score=score,
        embedding=embedding,
        blob=blob_from_payload(payload.get(BLOB_FIELD)),
    )


def _refuse_unselectable(collection: Any, veles_filter: Optional[dict]) -> None:
    """Refuse a filter on ``id`` that a point without ``_doc_id`` would make wrong.

    Such a point is read under its point id (:func:`_result_to_doc`); a
    filter on ``id`` reads the payload's ``_doc_id`` and cannot see it
    (:func:`velesdb_common.ids.refuse_filtered_ids_without_field`).
    """
    if "_doc_id" in fields_read(veles_filter):
        refuse_filtered_ids_without_field(collection, "_doc_id")


def _refuse_reserved_meta(documents: List[Document]) -> None:
    """Refuse a write the store cannot keep whole, before it starts.

    A meta that shadows a payload field, or a document field the store has
    nowhere to keep (:func:`~haystack_velesdb.document_fields.refuse_unstorable_fields`).
    """
    for doc in documents:
        refuse_unstorable_fields(doc)
        _doc_payload(doc)


def _build_int_id_map(documents: List[Document]) -> Dict[int, str]:
    """Map every document's point id back to its string ID, raising on an
    in-batch collision.

    Two distinct string IDs that map to the same point id (two hashes that
    meet, or a hash that meets the integer a decimal id names) would
    silently overwrite each other on upsert. This helper is the first
    line of defence: it detects collisions inside a single
    ``write_documents`` batch before any state hits the collection.
    """
    int_id_map: Dict[int, str] = {}
    for doc in documents:
        iid = point_id(doc.id)
        if iid in int_id_map and int_id_map[iid] != doc.id:
            raise ValueError(
                f"Point id collision in write batch: '{int_id_map[iid]}' and "
                f"'{doc.id}' map to the same point id {iid}. "
                "Rename one of the documents."
            )
        int_id_map[iid] = doc.id
    return int_id_map


def _enforce_fail_policy(col: Any, int_id_map: Dict[int, str]) -> None:
    """For ``DuplicatePolicy.FAIL``, raise if any incoming integer ID
    already exists in the collection, or if a stored point points to a
    different string ID (a point id collision across writes).

    Uses point-by-point ``col.get(int_ids)`` — O(batch_size) — instead of
    a full scroll, so collections larger than ``scroll_limit`` are still
    correctly enforced.
    """
    existing_points: List[Any] = col.get(list(int_id_map.keys()))
    conflicts: List[str] = []
    for point in existing_points:
        if point is None:
            continue
        iid = point["id"]
        existing_str = point.get("payload", {}).get("_doc_id", str(iid))
        str_id = int_id_map[iid]
        if existing_str != str_id:
            raise ValueError(
                f"Point id collision on write: incoming document '{str_id}' "
                f"maps to the same point id {iid} as existing document "
                f"'{existing_str}'. Rename one of the documents."
            )
        conflicts.append(str_id)
    if conflicts:
        raise DuplicateDocumentError(
            f"Documents already exist (policy=FAIL): {conflicts}"
        )


def _filter_skip_policy(
    col: Any, int_id_map: Dict[int, str], documents: List[Document]
) -> List[Document]:
    """For ``DuplicatePolicy.SKIP``: return only the documents whose
    integer ID does not already exist in the collection.

    Uses point-by-point ``col.get(int_ids)`` — same O(batch_size) shape as
    :func:`_enforce_fail_policy` — so collections larger than
    ``scroll_limit`` are still correctly handled.
    """
    existing_points: List[Any] = col.get(list(int_id_map.keys()))
    existing_int_ids: set[int] = {
        point["id"] for point in existing_points if point is not None
    }
    if not existing_int_ids:
        return documents
    str_to_int = {v: k for k, v in int_id_map.items()}
    return [doc for doc in documents if str_to_int[doc.id] not in existing_int_ids]


def _build_sparse_by_id(
    documents: List[Document],
    sparse_vectors: Optional[List[dict]],
) -> Dict[str, dict]:
    """Map each document id to its validated sparse vector.

    A document's sparse vector is its ``sparse_embedding`` or its entry in
    *sparse_vectors*, never both. Keying by document id (rather than list position) keeps the sparse
    vectors aligned with their documents even when ``DuplicatePolicy.SKIP``
    drops a subset before upsert. Each entry is validated as a flat
    ``dict[int, float]`` or a named ``dict[str, dict[int, float]]`` mapping.

    Raises:
        ValueError: If ``sparse_vectors`` is not one per document, or is
            given for a document that has a ``sparse_embedding``.
    """
    require_one_per_item("document", len(documents), sparse_vectors=sparse_vectors)
    given = list(sparse_vectors or [None] * len(documents))
    sparse_by_id: Dict[str, dict] = {}
    for doc, sparse_vector in zip(documents, given):
        own = sparse_embedding_of(doc)
        if own is not None and sparse_vector is not None:
            raise ValueError(
                f"Document '{doc.id}' has a sparse_embedding and an entry in "
                "sparse_vectors: give one of them; nothing was written."
            )
        chosen = own if own is not None else sparse_vector
        if chosen is not None:
            sparse_by_id[doc.id] = validate_named_sparse_vector(chosen)
    return sparse_by_id


def _documents_to_points(
    documents: List[Document],
    sparse_by_id: Dict[str, dict],
    *,
    collection: Any,
    collection_name: str,
) -> List[dict]:
    """Convert each document to its VelesDB point dict, for *collection*.

    What *collection* cannot store is refused first, before anything is
    written, with a ``ValueError`` naming the documents:

    - in a vector collection, every row stores a vector: a document without
      an embedding (``None`` or empty) — core would refuse the whole batch
      (``VELES-016``);
    - a metadata-only collection stores none: a document with an embedding
      or a sparse vector (:func:`velesdb_common.arguments.refuse_vectors_on_metadata_only`).

    *sparse_by_id* maps document ids to their sparse vector dict; each is
    attached to its point so the upsert creates the corresponding sparse
    index.
    """
    if collection.is_metadata_only():
        refuse_vectors_on_metadata_only(
            collection_name,
            "document",
            [doc.id for doc in documents if _has_embedding(doc) or doc.id in sparse_by_id],
        )
    else:
        _refuse_missing_embeddings(documents)
    return [
        _doc_to_point(doc, sparse_vector=sparse_by_id.get(doc.id)) for doc in documents
    ]


def _refuse_missing_embeddings(documents: List[Document]) -> None:
    """Refuse documents without an embedding, for a vector collection."""
    missing = [doc.id for doc in documents if not _has_embedding(doc)]
    if missing:
        raise ValueError(
            f"{len(missing)} document(s) have no embedding, and every document "
            "of a vector collection needs one; nothing was written. Embed them "
            f"first, or write them to a metadata-only collection: {missing[:10]}"
        )


def _has_embedding(doc: Document) -> bool:
    """Whether *doc* carries a non-empty embedding."""
    return doc.embedding is not None and len(doc.embedding) > 0


def _resolve_survivors_for_policy(
    col: Any,
    documents: List[Document],
    int_id_map: Dict[int, str],
    policy: DuplicatePolicy,
) -> Optional[List[Document]]:
    """Apply *policy* to *documents* against the collection's existing points.

    Shared by :meth:`VelesDBDocumentStore.write_documents` and
    :meth:`VelesDBDocumentStore.write_documents_streaming` — both need the
    exact same FAIL/SKIP/NONE·OVERWRITE resolution before choosing how to
    send the surviving points (single ``upsert`` vs. batched
    ``stream_insert``).

    Returns:
        The list of documents to write, or ``None`` when ``policy`` is
        ``SKIP`` and every incoming document already exists (caller should
        return 0 without touching the collection).
    """
    if policy == DuplicatePolicy.FAIL:
        _enforce_fail_policy(col, int_id_map)
        return documents
    if policy == DuplicatePolicy.SKIP:
        survivors = _filter_skip_policy(col, int_id_map, documents)
        return survivors or None
    return documents


def _row_writer(collection: Any, *, streaming: bool) -> Callable[[List[dict]], Any]:
    """The binding call that stores *collection*'s rows.

    A metadata-only collection stores payload rows, which the vector write
    paths do not take: its rows go through ``upsert_metadata`` whichever
    method wrote them. A vector collection's rows go through
    ``stream_insert`` when *streaming*, else ``upsert``.
    """
    if collection.is_metadata_only():
        return collection.upsert_metadata
    return collection.stream_insert if streaming else collection.upsert


def _flush_stream_batches(
    write: Callable[[List[dict]], Any], points: List[dict], batch_size: int
) -> None:
    """Send *points* in batches of *batch_size* through *write*.

    The batching, and the refusal of a ``batch_size`` that holds nothing,
    are :func:`velesdb_common.arguments.in_batches`.
    """
    for batch in in_batches(points, batch_size):
        write(batch)


class VelesDBDocumentStore(CollectionAdminMixin):
    """Haystack 2.x DocumentStore backed by a local VelesDB collection.

    Stores documents (with optional embeddings) in VelesDB and exposes the
    standard Haystack retrieval interface so this store works as a drop-in
    backend for ``EmbeddingRetriever`` and similar pipeline components.

    Args:
        path: Directory path where VelesDB persists data.
        collection_name: Name of the VelesDB collection to use.
        embedding_dim: Dimensionality of the embedding vectors.
        metric: Distance metric: ``"cosine"``, ``"euclidean"``, ``"dot"``,
            ``"hamming"``, or ``"jaccard"``.
        scroll_limit: Maximum documents returned by :meth:`filter_documents`.
            Increase this value when your collection exceeds 10 000 documents.
    """

    def __init__(  # pylint: disable=too-many-arguments,too-many-positional-arguments
        self,
        path: str = "./velesdb_haystack",
        collection_name: str = _DEFAULT_COLLECTION,
        embedding_dim: int = _DEFAULT_DIMENSION,
        metric: str = _DEFAULT_METRIC,
        scroll_limit: int = _DEFAULT_SCROLL_LIMIT,
    ) -> None:
        self._path = validate_path(path)
        self._collection_name = validate_collection_name(collection_name)
        self._embedding_dim = embedding_dim
        self._metric = validate_metric(metric)
        self._scroll_limit = scroll_limit
        self._db: Optional[Any] = None
        self._collection: Optional[Any] = None
        self._streaming: Optional[dict] = None

    # ------------------------------------------------------------------
    # Internal connection management
    # ------------------------------------------------------------------

    @property
    def collection_name(self) -> str:
        """Return the collection name (satisfies the CollectionAdminMixin contract)."""
        return self._collection_name

    def _get_db(self) -> Any:
        """Return the VelesDB database handle, opening it as needed.

        The handle is the process's one handle on the path
        (:func:`velesdb_common.database.open_database`): two stores on one
        path — an indexing and a query pipeline, a store per collection —
        share it.

        Required by ``CollectionAdminMixin`` (``get_stats``/``analyze``/
        ``train_pq``/``create_metadata_collection`` all go through this).
        """
        if self._db is None:
            self._db = open_database(self._path)
        return self._db

    def _persisted_settings(self) -> List[Setting]:
        """The settings a stored collection must have for this store."""
        return [("metric", "metric", self._metric), ("dimension", "embedding_dim", self._embedding_dim)]

    def _get_collection(self) -> Any:
        """The collection a write goes to: the stored one, or a new one.

        Only the write paths call this. A read goes through
        ``_open_existing_collection`` and creates nothing.
        """
        collection = self._open_existing_collection()
        if collection is None:
            collection = self._get_db().create_collection(
                self._collection_name,
                dimension=self._embedding_dim,
                metric=self._metric,
            )
            self._collection = collection
        return collection

    # ------------------------------------------------------------------
    # DocumentStore protocol
    # ------------------------------------------------------------------

    def count_documents(self) -> int:
        """Return the total number of documents in the store."""
        collection = self._open_existing_collection()
        if collection is None:
            return 0
        result = collection.count()
        return result if isinstance(result, int) else 0

    def filter_documents(
        self,
        filters: Optional[Dict[str, Any]] = None,
    ) -> List[Document]:
        """Return documents matching *filters*, or all documents when *None*.

        Each comes back as it was written: content, meta, ``blob`` and
        ``embedding`` (as Haystack's own stores return it here).

        *filters* must follow the standard Haystack 2.x filter dict shape
        (see https://docs.haystack.deepset.ai/docs/metadata-filtering).
        It is translated to the VelesDB native filter format before being
        forwarded to ``Collection.scroll``. The ``meta.<key>`` namespace
        used by Haystack is stripped because this DocumentStore stores
        metadata flat in the VelesDB payload.

        The real SDK returns ``Iterator[List[Dict]]`` and has no ``limit``
        kwarg, so we drive the iterator ourselves and stop once
        ``self._scroll_limit`` documents have been collected. Increase
        ``scroll_limit`` on the constructor for collections larger than
        the default 10 000.

        Raises:
            NotImplementedError: When *filters* uses an operator VelesDB
                does not support.
            ValueError: When *filters* is structurally malformed.
        """
        veles_filter = translate_filters(filters)
        col = self._open_existing_collection()
        documents: List[Document] = []
        if col is None:
            return documents
        _refuse_unselectable(col, veles_filter)
        for batch in col.scroll(filter=veles_filter):
            for raw in batch:
                if len(documents) >= self._scroll_limit:
                    return documents
                documents.append(_result_to_doc(raw, embedding=embedding_of(raw)))
        return documents

    def write_documents(
        self,
        documents: List[Document],
        policy: DuplicatePolicy = DuplicatePolicy.NONE,
        sparse_vectors: Optional[List[dict]] = None,
    ) -> int:
        """Write *documents* to VelesDB and return the number written.

        Honours every Haystack ``DuplicatePolicy`` value:

        - ``NONE`` / ``OVERWRITE`` — VelesDB upsert semantics: an existing
          point with the same integer ID is overwritten by the incoming one.
        - ``SKIP`` — incoming documents whose integer ID already exists in
          the collection are dropped silently; only the genuinely-new
          subset is upserted. The return value reflects the number of new
          documents actually written.
        - ``FAIL`` — pre-scans the collection (point-by-point lookup,
          O(batch_size)) and raises :class:`DuplicateDocumentError` if any
          incoming document already exists. Prefer ``OVERWRITE`` or
          ``NONE`` for large batches to avoid the pre-scan cost.

        Args:
            documents: Documents to write.
            policy: Duplicate-handling policy (see above).
            sparse_vectors: Optional list aligned with *documents*; each entry
                is a flat ``dict[int, float]`` or a named
                ``dict[str, dict[int, float]]`` mapping (e.g.
                ``{"bge_m3": {0: 1.5}}``). A named mapping creates the named
                sparse index so it can later be queried with
                ``sparse_index_name="bge_m3"``.

        Raises:
            DuplicateDocumentError: When *policy* is ``FAIL`` and at least
                one document already exists in the store.
            ValueError: When a point id collision is detected — two
                distinct string IDs that map to the same point id — when a
                document has no embedding and the collection stores
                vectors, when one carries a vector (dense or sparse) and the
                collection is metadata-only, or when a ``meta`` key is a
                payload field the store writes itself (nothing is written then).
        """
        if not documents:
            return 0
        sparse_by_id = _build_sparse_by_id(documents, sparse_vectors)
        _refuse_reserved_meta(documents)
        int_id_map = _build_int_id_map(documents)
        col = self._get_collection()
        survivors = _resolve_survivors_for_policy(col, documents, int_id_map, policy)
        if survivors is None:
            return 0
        points = _documents_to_points(
            survivors, sparse_by_id, collection=col, collection_name=self._collection_name
        )
        result = _row_writer(col, streaming=False)(points)
        return result if isinstance(result, int) else len(points)

    def stream_insert(
        self,
        documents: List[Document],
        sparse_vectors: Optional[List[dict]] = None,
    ) -> int:
        """Insert *documents* via VelesDB's streaming ingestion channel.

        Sends every point through ``Collection.stream_insert`` in a single
        call (a metadata-only collection's rows go through
        ``upsert_metadata``, see :func:`_row_writer`). Unlike :meth:`write_documents`, this bypasses the
        ``DuplicatePolicy`` checks (streaming is an append-only bulk-loading
        path) — pre-dedupe on the caller side if that matters. For very
        large batches where the bounded streaming channel's backpressure
        should be respected across multiple sends, use
        :meth:`write_documents_streaming` instead.

        Mirrors ``langchain_velesdb.VelesDBVectorStore.stream_insert`` and
        ``llamaindex_velesdb.VelesDBVectorStore.stream_insert``, which
        forward the same way to ``collection.stream_insert``.

        Args:
            documents: Documents to insert.
            sparse_vectors: Optional list aligned with *documents*; see
                :meth:`write_documents` for the accepted shapes.

        Returns:
            Number of points inserted.

        Raises:
            ValueError: When a document has no embedding and the collection
                stores vectors, or carries a vector and the collection is
                metadata-only (nothing is written then).
        """
        if not documents:
            return 0
        _refuse_reserved_meta(documents)
        sparse_by_id = _build_sparse_by_id(documents, sparse_vectors)
        col = self._with_streaming(self._get_collection())
        points = _documents_to_points(
            documents, sparse_by_id, collection=col, collection_name=self._collection_name
        )
        _row_writer(col, streaming=True)(points)
        return len(points)

    def write_documents_streaming(
        self,
        documents: List[Document],
        policy: DuplicatePolicy = DuplicatePolicy.NONE,
        sparse_vectors: Optional[List[dict]] = None,
        batch_size: int = 100,
    ) -> int:
        """Write *documents* using the streaming ingestion channel, batched.

        Same ``DuplicatePolicy`` semantics as :meth:`write_documents`, but
        points are sent through ``Collection.stream_insert`` in
        ``batch_size``-sized chunks instead of one ``upsert`` call — better
        throughput for large bulk loads, with built-in backpressure. Mirrors
        the ``add_texts_streaming`` (LangChain) / ``add_streaming``
        (LlamaIndex) pattern.

        Args:
            documents: Documents to write.
            policy: Duplicate-handling policy (see :meth:`write_documents`).
            sparse_vectors: Optional list aligned with *documents*; see
                :meth:`write_documents` for the accepted shapes.
            batch_size: Number of points per streaming batch. Defaults to 100.

        Returns:
            Number of points written.

        Raises:
            DuplicateDocumentError: When *policy* is ``FAIL`` and at least
                one document already exists in the store.
            ValueError: When a point id collision is detected, or when a
                document has no embedding and the collection stores vectors,
                or carries a vector and the collection is metadata-only
                (nothing is written then).
        """
        if not documents:
            return 0
        sparse_by_id = _build_sparse_by_id(documents, sparse_vectors)
        _refuse_reserved_meta(documents)
        int_id_map = _build_int_id_map(documents)
        col = self._with_streaming(self._get_collection())
        survivors = _resolve_survivors_for_policy(col, documents, int_id_map, policy)
        if survivors is None:
            return 0
        points = _documents_to_points(
            survivors, sparse_by_id, collection=col, collection_name=self._collection_name
        )
        _flush_stream_batches(_row_writer(col, streaming=True), points, batch_size)
        return len(points)

    def delete_documents(
        self,
        document_ids: Optional[List[str]] = None,
    ) -> None:
        """Delete documents identified by their Haystack string IDs."""
        collection = self._open_existing_collection() if document_ids else None
        if collection is None:
            return
        collection.delete([point_id(did) for did in document_ids])

    def flush(self) -> None:
        """Flush pending changes to disk.

        Mirrors ``VelesDBVectorStore.flush()`` in the LangChain and
        LlamaIndex integrations. Note this does **not** guarantee
        read-your-writes visibility for :meth:`stream_insert` /
        :meth:`write_documents_streaming`: those go through a bounded async
        channel with its own background flush interval (engine default
        ~50ms) that is independent of this disk flush. A point inserted via
        the streaming channel may only become visible to reads after that
        interval elapses.
        """
        collection = self._open_existing_collection()
        if collection is not None:
            collection.flush()

    def embedding_retrieval(
        self,
        query_embedding: List[float],
        *,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        scale_score: bool = True,
        fusion: Optional[str] = None,
        fusion_params: Optional[dict] = None,
        return_embedding: bool = False,
    ) -> List[Document]:
        """Return the *top_k* documents most similar to *query_embedding*.

        Args:
            query_embedding: Dense query vector.
            top_k: Maximum number of documents to return.
            filters: Optional Haystack 2.x filter dict to restrict the search
                space. Translated to VelesDB native shape before being
                forwarded; ``meta.<key>`` is stripped to ``<key>``.
            scale_score: When ``True``, scores are in ``[0, 1]`` and
                higher-is-closer: cosine normalised from ``[-1, 1]``, a
                ``euclidean`` or ``hamming`` distance ``d`` mapped to
                ``1 / (1 + d)``, an inner product ``s`` (``dot``) to
                ``expit(s / 100)`` as Haystack's own stores scale it, Jaccard
                unchanged. When ``False``, raw scores are returned. A fused
                (``fusion``) score is the engine's and is not scaled to
                ``[0, 1]``; a distance it keeps (``average``, ``maximum`` or
                ``weighted`` over a distance metric) is mapped to
                ``1 / (1 + d)`` either way, so it is higher-is-closer too.
            fusion: Optional fusion strategy name applied to the ranking —
                one of ``"average"``, ``"maximum"``, ``"rrf"``, ``"weighted_rrf"``,
                ``"weighted"``, ``"relative_score"`` / ``"rsf"``. When set,
                the query is ranked through the chosen
                :class:`velesdb.FusionStrategy`, which changes the result
                ordering relative to the default dense ranking. ``filters``
                restrict a fused search as they do a dense one.
            fusion_params: Optional parameters for *fusion*, only the keys
                that strategy reads (see
                :func:`velesdb_common.fusion.build_fusion_strategy`); refused
                without *fusion*.
            return_embedding: Whether each document comes back with its
                ``embedding`` (Haystack's convention, off by default as in
                its own stores). A search result carries none: the vectors
                are fetched by id, one more call.

        Raises:
            NotImplementedError: When *filters* uses an operator VelesDB
                does not support.
            ValueError: When *filters* is structurally malformed, *top_k*
                is negative, or *fusion_params* holds a key the strategy does
                not read or comes without *fusion*.
        """
        strategy = optional_fusion_strategy(fusion, fusion_params)

        def search(collection: Any, veles_filter: Optional[dict]) -> List[Document]:
            if strategy is not None:
                return self._fusion_retrieval(query_embedding, top_k, veles_filter, fusion, strategy)
            options = velesdb.SearchOptions(vector=query_embedding, k=top_k, filter=veles_filter)
            return [
                _result_to_doc(r, scale_score=scale_score, metric=self._metric)
                for r in collection.search_request(options)
            ]

        return self._retrieve(top_k, filters, return_embedding, search)

    def sparse_embedding_retrieval(  # pylint: disable=too-many-arguments
        self,
        query_sparse_embedding: Any,
        *,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        scale_score: bool = False,
        return_embedding: bool = False,
        sparse_index_name: Optional[str] = None,
    ) -> List[Document]:
        """Return the *top_k* documents whose sparse vectors best match the query.

        Reads the sparse index a document's ``sparse_embedding`` (or a flat
        ``sparse_vectors`` entry) is written to, or the named one
        *sparse_index_name* names. The score is the sparse inner product;
        *scale_score* maps it to ``[0, 1]`` as Haystack's stores map an inner
        product (``expit(s / 100)``). *filters* restrict the search where
        the engine filters a sparse-only search (velesdb 8.2.0 refuses them
        with a ``ValueError``). *return_embedding* as in
        :meth:`embedding_retrieval`.

        Raises:
            ValueError: When *top_k* is negative, the query is not a valid
                sparse vector, or *filters* is malformed.
        """
        sparse = validate_sparse_vector(sparse_vector_of(query_sparse_embedding))

        def search(collection: Any, veles_filter: Optional[dict]) -> List[Document]:
            options = velesdb.SearchOptions(
                sparse_vector=sparse, k=top_k, filter=veles_filter, sparse_index_name=sparse_index_name
            )
            return [
                _result_to_doc(r, scale_score=scale_score, metric="dot")
                for r in collection.search_request(options)
            ]

        return self._retrieve(top_k, filters, return_embedding, search)

    def hybrid_retrieval(  # pylint: disable=too-many-arguments
        self,
        query_embedding: List[float],
        query_sparse_embedding: Any,
        *,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        return_embedding: bool = False,
        sparse_index_name: Optional[str] = None,
    ) -> List[Document]:
        """Return the *top_k* documents of the dense and the sparse ranking, fused.

        One engine search over both vectors: the engine ranks the documents
        by *query_embedding* and by *query_sparse_embedding* (the sparse
        index of :meth:`sparse_embedding_retrieval`) and fuses the two
        rankings (reciprocal rank fusion). The score is the fused one,
        higher for a closer document; it is not scaled. *filters* restrict
        both rankings; *return_embedding* as in :meth:`embedding_retrieval`.

        Raises:
            ValueError: When *top_k* is negative, the sparse query is not a
                valid sparse vector, or *filters* is malformed.
        """
        sparse = validate_sparse_vector(sparse_vector_of(query_sparse_embedding))

        def search(collection: Any, veles_filter: Optional[dict]) -> List[Document]:
            options = velesdb.SearchOptions(
                vector=query_embedding,
                sparse_vector=sparse,
                k=top_k,
                filter=veles_filter,
                sparse_index_name=sparse_index_name,
            )
            return [
                _result_to_doc(r, metric=self._metric, higher_is_better=True)
                for r in collection.search_request(options)
            ]

        return self._retrieve(top_k, filters, return_embedding, search)

    def _retrieve(
        self,
        top_k: int,
        filters: Optional[Dict[str, Any]],
        return_embedding: bool,
        search: Callable[[Any, Optional[dict]], List[Document]],
    ) -> List[Document]:
        """What the retrieval methods share around their *search*.

        *top_k* is checked and *filters* translated before anything is read;
        a store with no collection finds nothing; the documents get their
        embeddings when *return_embedding* is set.
        """
        require_count("top_k", top_k, minimum=0)
        veles_filter = translate_filters(filters)
        collection = self._open_existing_collection()
        if collection is None:
            return []
        _refuse_unselectable(collection, veles_filter)
        documents = search(collection, veles_filter)
        return fill_embeddings(collection, documents) if return_embedding else documents

    def _fusion_retrieval(
        self,
        query_embedding: List[float],
        top_k: int,
        veles_filter: Optional[Dict[str, Any]],
        fusion: str,
        strategy: Any,
    ) -> List[Document]:
        """Rank a single query through *strategy*, the strategy *fusion* names.

        Delegates to ``Collection.multi_query_search`` with a one-element
        query list so the chosen strategy decides the fused scores. The
        strategy comes from :func:`velesdb_common.fusion.optional_fusion_strategy`
        (the builder the LangChain and LlamaIndex integrations use).
        *veles_filter* is the translated filter, or ``None``.
        """
        collection = self._open_existing_collection()
        results: List[dict] = collection.multi_query_search(
            vectors=[query_embedding],
            top_k=top_k,
            fusion=strategy,
            filter=veles_filter,
        )
        # Fused scores are strategy-derived, not metric similarities: no
        # cosine rescaling, but a score-space strategy over a distance metric
        # still returns distances, which are made higher-is-closer.
        higher_is_better = fused_higher_is_better(strategy, fusion, self._metric)
        return [
            _result_to_doc(r, metric=self._metric, higher_is_better=higher_is_better)
            for r in results
        ]

    # ------------------------------------------------------------------
    # Haystack pipeline serialisation
    # ------------------------------------------------------------------

    def to_dict(self) -> Dict[str, Any]:
        """Serialise the store configuration for Haystack pipeline YAML."""
        return default_to_dict(
            self,
            path=self._path,
            collection_name=self._collection_name,
            embedding_dim=self._embedding_dim,
            metric=self._metric,
            scroll_limit=self._scroll_limit,
        )

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "VelesDBDocumentStore":
        """Restore a store instance from a Haystack pipeline config dict."""
        return default_from_dict(cls, data)
