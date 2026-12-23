"""Point construction helpers for LangChain VelesDB VectorStore.

Extracted from vectorstore.py to keep each module under the 500 NLOC
limit. Contains functions for building VelesDB point dicts and flushing
batches through the streaming insertion channel.
"""

from __future__ import annotations

from typing import Any, List, Optional

from velesdb_common.arguments import in_batches
from velesdb_common.payload import merge_metadata

from langchain_velesdb._common import ID_FIELD, TEXT_FIELD


def refuse_payload_fields(metadata: Optional[dict]) -> None:
    """Refuse a metadata key the store writes itself, before anything is built.

    The check :func:`build_point` makes, run with a write's other argument
    checks so a refused write embeds nothing.

    Raises:
        TypeError, ValueError: as :func:`velesdb_common.payload.merge_metadata`.
    """
    merge_metadata({}, metadata, reserved=(TEXT_FIELD, ID_FIELD))


def build_point(  # pylint: disable=too-many-arguments,too-many-positional-arguments
    int_id: int,
    text: str,
    embedding: List[float],
    metadata: Optional[dict] = None,
    sparse_vector: Optional[dict] = None,
    doc_id: Optional[str] = None,
) -> dict:
    """Build a single VelesDB point dict.

    Args:
        int_id: Numeric point identifier.
        doc_id: The id the document is written under; stored in the
            payload so a read returns it as ``Document.id``.
        text: Document text for the payload.
        embedding: Dense embedding vector.
        metadata: Optional metadata, stored whole next to ``text``.
        sparse_vector: Optional sparse vector dict for hybrid search.

    Returns:
        A VelesDB point dict ready for upsert or stream_insert.

    Raises:
        ValueError: If a metadata key is a payload field the store writes
            itself (:func:`velesdb_common.payload.merge_metadata`).
    """
    fields = {TEXT_FIELD: text}
    if doc_id is not None:
        fields[ID_FIELD] = doc_id
    payload = merge_metadata(fields, metadata, reserved=(TEXT_FIELD, ID_FIELD))
    point: dict = {"id": int_id, "vector": embedding, "payload": payload}
    if sparse_vector is not None:
        point["sparse_vector"] = sparse_vector
    return point


def flush_stream_batches(collection: Any, points: list, batch_size: int) -> None:
    """Send points to a collection in batches via stream_insert.

    Args:
        collection: VelesDB collection with a ``stream_insert`` method.
        points: List of point dicts to insert.
        batch_size: Maximum number of points per streaming batch.

    Raises:
        TypeError, ValueError: ``batch_size`` is not a whole number of at
            least 1; nothing is sent.
    """
    for batch in in_batches(points, batch_size):
        collection.stream_insert(batch)
