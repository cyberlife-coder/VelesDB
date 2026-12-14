"""Node construction helpers for LlamaIndex VelesDB VectorStore.

Extracted from vectorstore.py to keep each module under the 500 NLOC
limit. Contains functions for building VelesDB point dicts from
LlamaIndex nodes and flushing batches through the streaming channel.
"""

from __future__ import annotations

from typing import Any, List, Optional

from llama_index.core.schema import BaseNode

from velesdb_common.arguments import in_batches, require_one_per_item
from velesdb_common.payload import merge_metadata

from llamaindex_velesdb._common import point_id

# The payload fields the store writes itself. ``ref_doc_id`` is only written
# for a node that has a source document, and is reserved on every node.
PAYLOAD_FIELDS = ("text", "node_id", "ref_doc_id")


def validate_all_embeddings(nodes: List[BaseNode]) -> None:
    """Validate that every node has an embedding (required for sparse alignment).

    Args:
        nodes: List of LlamaIndex nodes to check.

    Raises:
        ValueError: If any node is missing an embedding.
    """
    for i, node in enumerate(nodes):
        if node.get_embedding() is None:
            raise ValueError(
                f"Node at index {i} has no embedding. All nodes must have embeddings "
                f"when sparse_vectors are provided to preserve index alignment."
            )


def build_node_payload(node: BaseNode) -> dict:
    """Build a VelesDB payload dict from a LlamaIndex node.

    Args:
        node: A LlamaIndex node with optional metadata.

    Returns:
        Dict with ``text`` and ``node_id`` keys, plus ``ref_doc_id`` when the
        node references a source document, plus the node's metadata, whole.

    Raises:
        ValueError: If a metadata key is one of :data:`PAYLOAD_FIELDS`.
    """
    fields: dict = {"text": node.get_content(), "node_id": node.node_id}
    # Persist the source-document id so delete(ref_doc_id) can find every
    # chunk that belongs to the document.
    ref_doc_id = getattr(node, "ref_doc_id", None)
    if ref_doc_id is not None:
        fields["ref_doc_id"] = ref_doc_id
    return merge_metadata(fields, getattr(node, "metadata", None), reserved=PAYLOAD_FIELDS)


def build_points(
    nodes: List[BaseNode],
    sparse_vectors: Optional[list] = None,
) -> list:
    """Convert nodes to VelesDB points; every node must have an embedding.

    The one conversion of every write path: nothing is skipped, so the ids a
    write returns are the points it stored.

    Args:
        nodes: List of LlamaIndex nodes — all must have embeddings.
        sparse_vectors: Optional sparse vector dicts, one per node.

    Returns:
        List of VelesDB point dicts.

    Raises:
        ValueError: If a node has no embedding, if ``sparse_vectors`` is not
            one per node, or if a metadata key is a payload field.
    """
    require_one_per_item("node", len(nodes), sparse_vectors=sparse_vectors)
    points: list = []
    for idx, node in enumerate(nodes):
        embedding = node.get_embedding() if node.embedding is not None else None
        if embedding is None:
            raise ValueError(
                f"Node at index {idx} (id={node.node_id!r}) has no embedding. "
                f"Every node written to the store must have one."
            )
        point: dict = {
            "id": point_id(node.node_id),
            "vector": embedding,
            "payload": build_node_payload(node),
        }
        if sparse_vectors is not None:
            point["sparse_vector"] = sparse_vectors[idx]
        points.append(point)
    return points


def flush_in_batches(collection: Any, points: list, batch_size: int) -> None:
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
