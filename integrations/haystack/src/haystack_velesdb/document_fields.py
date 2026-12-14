"""How a ``Document``'s fields beyond id, content and meta are stored.

Every field a ``Document`` carries is kept or refused by name; none is
dropped silently:

- ``embedding`` is the point's dense vector, read back from it.
- ``sparse_embedding`` is the point's sparse vector (the default sparse
  index), the one ``write_documents(sparse_vectors=...)`` also writes: both
  for one document is refused.
- ``blob`` is stored in the payload under :data:`BLOB_FIELD`, its bytes in
  base64, and read back as the same ``ByteStream``.
- A field the store has nowhere to keep (``dataframe`` in Haystack 2.x,
  ``multivector_embedding`` in 3.x) is refused when set.
"""

from __future__ import annotations

import base64
import dataclasses
from typing import Any, Dict, List, Optional

from haystack.dataclasses import ByteStream, Document

from velesdb_common.ids import point_id

__all__ = [
    "BLOB_FIELD",
    "blob_from_payload",
    "blob_payload",
    "embedding_of",
    "fill_embeddings",
    "refuse_unstorable_fields",
    "sparse_embedding_of",
    "sparse_vector_of",
]

#: The payload key a document's ``blob`` is stored under.
BLOB_FIELD = "_blob"

#: Document fields this store cannot keep: a write that sets one is refused.
_UNSTORABLE_FIELDS = ("dataframe", "multivector_embedding")


def refuse_unstorable_fields(doc: Document) -> None:
    """Refuse *doc* if it sets a field the store cannot keep.

    Raises:
        ValueError: naming the document and the field.
    """
    for name in _UNSTORABLE_FIELDS:
        if getattr(doc, name, None) is not None:
            raise ValueError(
                f"Document '{doc.id}' has a {name}, which VelesDBDocumentStore "
                "cannot store; nothing was written. Remove it from the document "
                "first (or keep it in meta in a JSON form)."
            )


def blob_payload(blob: ByteStream) -> Dict[str, Any]:
    """The payload value that stores *blob*: its bytes in base64, its type, its meta."""
    return {
        "data": base64.b64encode(blob.data).decode("ascii"),
        "mime_type": blob.mime_type,
        "meta": blob.meta,
    }


def blob_from_payload(stored: Any) -> Optional[ByteStream]:
    """The ``ByteStream`` :func:`blob_payload` stored, or ``None``."""
    if not isinstance(stored, dict) or not isinstance(stored.get("data"), str):
        return None
    return ByteStream(
        data=base64.b64decode(stored["data"]),
        mime_type=stored.get("mime_type"),
        meta=dict(stored.get("meta") or {}),
    )


def sparse_vector_of(sparse: Any) -> Dict[int, float]:
    """A Haystack ``SparseEmbedding`` as a flat ``{index: value}`` sparse vector."""
    return {int(index): float(value) for index, value in zip(sparse.indices, sparse.values)}


def sparse_embedding_of(doc: Document) -> Optional[Dict[int, float]]:
    """*doc*'s ``sparse_embedding`` as a flat ``{index: value}`` sparse vector.

    ``None`` when the document has none (or the installed Haystack has no
    such field).
    """
    sparse = getattr(doc, "sparse_embedding", None)
    return None if sparse is None else sparse_vector_of(sparse)


def embedding_of(point: Dict[str, Any]) -> Optional[List[float]]:
    """The dense vector of a scrolled or fetched *point*, as Python floats."""
    vector = point.get("vector")
    if vector is None or len(vector) == 0:
        return None
    return [float(value) for value in vector]


def fill_embeddings(collection: Any, documents: List[Document]) -> List[Document]:
    """*documents*, each with its ``embedding`` read from its stored point.

    A search result carries no vector: the points are fetched by id
    (``Collection.get``), one call for the whole list. The documents are
    copied, not changed in place (Haystack warns against that).
    """
    points = collection.get([point_id(doc.id) for doc in documents]) if documents else []
    return [
        dataclasses.replace(doc, embedding=embedding_of(point) if point is not None else None)
        for doc, point in zip(documents, points)
    ]
