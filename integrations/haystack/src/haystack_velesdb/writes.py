"""How a write of Haystack documents becomes VelesDB points.

The payload of a document, what a collection refuses to store, and how a
``DuplicatePolicy`` picks the documents of a batch that are written — the
steps :class:`~haystack_velesdb.document_store.VelesDBDocumentStore`'s
three write methods share.
"""

from __future__ import annotations

from typing import Any, Callable, Dict, List, Optional, Tuple

from haystack.dataclasses import Document
from haystack.document_stores.errors import DuplicateDocumentError
from haystack.document_stores.types import DuplicatePolicy

from haystack_velesdb.document_fields import (
    BLOB_FIELD,
    blob_payload,
    refuse_unstorable_fields,
    sparse_embedding_of,
)
from velesdb_common.arguments import (
    in_batches,
    refuse_vectors_on_metadata_only,
    require_one_per_item,
)
from velesdb_common.collection_admin import require_dimension
from velesdb_common.ids import point_id
from velesdb_common.payload import merge_metadata
from velesdb_common.security import validate_named_sparse_vector

__all__ = [
    "RESERVED_PAYLOAD_KEYS",
    "require_documents",
    "batch_under_policy",
    "build_int_id_map",
    "build_sparse_by_id",
    "documents_to_points",
    "flush_stream_batches",
    "refuse_before_writing",
    "resolve_survivors_for_policy",
    "row_writer",
]

# Reserved keys stored by this integration in the VelesDB payload.
RESERVED_PAYLOAD_KEYS = frozenset({"_doc_id", "content", BLOB_FIELD})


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
    return merge_metadata(fields, doc.meta, reserved=RESERVED_PAYLOAD_KEYS)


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


def require_documents(documents: Any) -> None:
    """Refuse anything but a list of ``Document`` objects, before it is read.

    Haystack's contract for ``write_documents``: a ``ValueError``. A string
    used to be iterated character by character, and an item that is not a
    ``Document`` to fail on its missing ``id``.

    Raises:
        ValueError: naming what was given.
    """
    if not isinstance(documents, list):
        raise ValueError(f"documents must be a list of Document, got {type(documents).__name__}")
    for document in documents:
        if not isinstance(document, Document):
            raise ValueError(
                f"documents must be a list of Document, got an item of type {type(document).__name__}"
            )


def refuse_unwritable(documents: List[Document]) -> None:
    """Refuse a write the store cannot keep whole, before it starts.

    A meta that shadows a payload field, or a document field the store has
    nowhere to keep (:func:`~haystack_velesdb.document_fields.refuse_unstorable_fields`).
    """
    for doc in documents:
        refuse_unstorable_fields(doc)
        _doc_payload(doc)


def build_int_id_map(documents: List[Document]) -> Dict[int, str]:
    """Map every document's point id back to its string ID, raising on an
    in-batch collision.

    Two distinct string IDs that map to the same point id (two hashes that
    meet, or a hash that meets the integer a decimal id names) would
    silently overwrite each other on upsert. This helper detects them
    inside one batch, under every policy, before anything is written.
    Across writes only ``FAIL`` detects one (:func:`_enforce_fail_policy`):
    ``SKIP`` keeps the stored document, ``NONE`` / ``OVERWRITE`` replace it.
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
    a full scroll: the cost follows the batch, not the collection.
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
    :func:`_enforce_fail_policy`: the cost follows the batch, not the
    collection.
    """
    existing_points: List[Any] = col.get(list(int_id_map.keys()))
    existing_int_ids: set[int] = {
        point["id"] for point in existing_points if point is not None
    }
    if not existing_int_ids:
        return documents
    str_to_int = {v: k for k, v in int_id_map.items()}
    return [doc for doc in documents if str_to_int[doc.id] not in existing_int_ids]


def build_sparse_by_id(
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


def documents_to_points(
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
            [doc.id for doc in documents if has_embedding(doc) or doc.id in sparse_by_id],
        )
    else:
        refuse_missing_embeddings(documents)
    return [
        _doc_to_point(doc, sparse_vector=sparse_by_id.get(doc.id)) for doc in documents
    ]


def refuse_missing_embeddings(documents: List[Document]) -> None:
    """Refuse documents without an embedding, for a vector collection."""
    missing = [doc.id for doc in documents if not has_embedding(doc)]
    if missing:
        raise ValueError(
            f"{len(missing)} document(s) have no embedding, and every document "
            "of a vector collection needs one; nothing was written. Embed them "
            f"first, or write them to a metadata-only collection: {missing[:10]}"
        )


def refuse_before_writing(
    stored: Any, documents: List[Document], *, dimension: int, collection_name: str
) -> None:
    """Refuse, before the collection is created or written to, what it cannot store.

    *documents* are those the write stores: a ``DuplicatePolicy`` has picked
    them. What no collection keeps comes first (:func:`refuse_unwritable`).
    *stored* is the stored collection, or ``None`` when the write creates a
    vector collection of *dimension*. A document without an embedding is
    refused for a collection the write creates (a stored one refuses it in
    :func:`documents_to_points`, as a metadata-only one refuses vectors);
    every embedding must have the collection's length — the engine refused
    one after creating the collection, and velesdb 8.2.0 answered a streamed
    one with "streaming is not configured".

    Raises:
        ValueError: a document no collection keeps whole, or one without an
            embedding, for a new collection.
        velesdb.DimensionMismatchError: an embedding of another length.
    """
    refuse_unwritable(documents)
    if stored is not None and stored.is_metadata_only():
        return
    if stored is None:
        refuse_missing_embeddings(documents)
    target = dimension if stored is None else getattr(stored, "dimension", 0)
    if target:  # a stored collection whose binding reports none: the engine checks
        require_dimension(
            [doc.embedding for doc in documents if has_embedding(doc)],
            target,
            f"collection '{collection_name}'",
        )


def batch_under_policy(
    documents: List[Document],
    sparse_vectors: Optional[List[dict]],
    policy: Any,
) -> Tuple[List[Document], Optional[List[dict]]]:
    """The documents of one batch that *policy* writes, with their sparse vectors.

    *policy* must be a ``DuplicatePolicy``: anything else used to match no
    branch and overwrite. An id twice in the batch follows the policy as an
    id already stored does: ``FAIL`` refuses the batch, ``SKIP`` keeps the
    first, ``OVERWRITE`` and ``NONE`` keep the last — so the count a write
    returns is the number of documents it stores.

    Raises:
        ValueError: If *policy* is not a ``DuplicatePolicy``, or
            *sparse_vectors* is not one per document.
        DuplicateDocumentError: Under ``FAIL``, naming the ids given twice.
    """
    if not isinstance(policy, DuplicatePolicy):
        raise ValueError(f"policy must be a DuplicatePolicy, got {policy!r}")
    require_one_per_item("document", len(documents), sparse_vectors=sparse_vectors)
    kept = _kept_positions(documents, policy)
    if len(kept) == len(documents):
        return documents, sparse_vectors
    sparse_kept = None if sparse_vectors is None else [sparse_vectors[i] for i in kept]
    return [documents[i] for i in kept], sparse_kept


def _kept_positions(documents: List[Document], policy: DuplicatePolicy) -> List[int]:
    """The positions of the documents *policy* keeps when an id repeats."""
    first: Dict[str, int] = {}
    last: Dict[str, int] = {}
    for position, doc in enumerate(documents):
        first.setdefault(doc.id, position)
        last[doc.id] = position
    if len(last) == len(documents):
        return list(range(len(documents)))
    if policy == DuplicatePolicy.FAIL:
        twice = sorted(doc_id for doc_id in last if first[doc_id] != last[doc_id])
        raise DuplicateDocumentError(
            f"Documents given more than once in one batch (policy=FAIL): {twice}; "
            "nothing was written"
        )
    return sorted((first if policy == DuplicatePolicy.SKIP else last).values())


def has_embedding(doc: Document) -> bool:
    """Whether *doc* carries a non-empty embedding."""
    return doc.embedding is not None and len(doc.embedding) > 0


def resolve_survivors_for_policy(
    col: Any,
    documents: List[Document],
    int_id_map: Dict[int, str],
    policy: DuplicatePolicy,
) -> List[Document]:
    """Apply *policy* to *documents* against the collection's existing points.

    Shared by :meth:`VelesDBDocumentStore.write_documents` and
    :meth:`VelesDBDocumentStore.write_documents_streaming` — both need the
    exact same FAIL/SKIP/NONE·OVERWRITE resolution before choosing how to
    send the surviving points (single ``upsert`` vs. batched
    ``stream_insert``).

    Returns:
        The documents to write: none when ``policy`` is ``SKIP`` and every
        incoming document already exists.
    """
    if policy == DuplicatePolicy.FAIL:
        _enforce_fail_policy(col, int_id_map)
        return documents
    if policy == DuplicatePolicy.SKIP:
        return _filter_skip_policy(col, int_id_map, documents)
    return documents


def row_writer(collection: Any, *, streaming: bool) -> Callable[[List[dict]], Any]:
    """The binding call that stores *collection*'s rows.

    A metadata-only collection stores payload rows, which the vector write
    paths do not take: its rows go through ``upsert_metadata`` whichever
    method wrote them. A vector collection's rows go through
    ``stream_insert`` when *streaming*, else ``upsert``.
    """
    if collection.is_metadata_only():
        return collection.upsert_metadata
    return collection.stream_insert if streaming else collection.upsert


def flush_stream_batches(
    write: Callable[[List[dict]], Any], points: List[dict], batch_size: int
) -> None:
    """Send *points* in batches of *batch_size* through *write*.

    The batching, and the refusal of a ``batch_size`` that holds nothing,
    are :func:`velesdb_common.arguments.in_batches`.
    """
    for batch in in_batches(points, batch_size):
        write(batch)
