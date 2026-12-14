"""What the store does with each field of a ``VectorStoreQuery``.

A field is read, or the query is refused: LlamaIndex's retriever fills the
same ``VectorStoreQuery`` for every store, and a store that silently skips
``mode`` or ``doc_ids`` answers another question than the one asked. One
field is the exception: ``node_ids`` restricts nothing. Some LlamaIndex
stores restrict a query to it; this one cannot tell the list
``VectorStoreIndex.as_retriever()`` fills in from a restriction the caller
asked for. The retriever fills it from the index's ``nodes_dict``, which
for a store that keeps the text holds only the nodes LlamaIndex keeps
itself (an ``IndexNode``, an ``ImageNode``), so the list is partial by
construction; restricting to it hid every text node. The trade-off: a
caller's own ``node_ids`` is not honoured either. ``doc_ids``, or a filter
on the ``node_id`` key, restricts a query.
This module holds the reading of the fields that do not depend on the
search that follows; :mod:`llamaindex_velesdb.search_ops` runs the search.
"""

from __future__ import annotations

from typing import Any, List, Optional, Sequence

from velesdb_common import filters as conditions

from llamaindex_velesdb.filter_ops import metadata_filters_to_core_filter

SUPPORTED_MODES = ("default", "hybrid", "text_search")
# What ``query()`` reads from ``**kwargs`` in the default (dense) mode.
DENSE_OPTIONS = ("sparse_vector", "sparse_index_name", "search_quality")

# Fields no mode of this store reads, and the reason given to the caller.
_NEVER_READ = {
    "sparse_top_k": "the engine fuses the rankings itself and takes no separate sparse top-k",
    "mmr_threshold": "the store runs no MMR query",
    "output_fields": "a query returns whole nodes",
    "embedding_field": "a collection has one dense vector per node",
}
# Fields only the hybrid mode reads.
_HYBRID_ONLY = ("alpha", "hybrid_top_k")


def query_mode(query: Any) -> str:
    """The mode of ``query``, as one of :data:`SUPPORTED_MODES`.

    Raises:
        ValueError: For any other ``VectorStoreQueryMode``, by name.
    """
    raw = getattr(query, "mode", None)
    mode = "default" if raw is None else str(getattr(raw, "value", raw)).lower()
    if mode not in SUPPORTED_MODES:
        supported = ", ".join(repr(name) for name in SUPPORTED_MODES)
        raise ValueError(
            f"Unsupported VectorStoreQueryMode {mode!r}: this store runs {supported}"
        )
    return mode


def refuse_unread_fields(query: Any, mode: str) -> None:
    """Refuse a query that sets a field its mode does not read.

    Raises:
        ValueError: Naming the field and why it is not read.
    """
    for name, reason in _NEVER_READ.items():
        if getattr(query, name, None) is not None:
            raise ValueError(f"VectorStoreQuery.{name} is not supported: {reason}")
    if mode == "hybrid":
        return
    for name in _HYBRID_ONLY:
        if getattr(query, name, None) is not None:
            raise ValueError(
                f"VectorStoreQuery.{name} is read in mode 'hybrid' only; "
                f"this query runs in mode {mode!r}"
            )


def nodes_filter(
    filters: Any = None,
    node_ids: Optional[Sequence[str]] = None,
    doc_ids: Optional[Sequence[str]] = None,
) -> Optional[dict]:
    """The engine filter selecting the stored nodes a caller designates.

    ``filters``, ``node_ids`` and ``doc_ids`` restrict together. An empty id
    list restricts nothing — LlamaIndex's retriever sends one when no id was
    asked for.
    """
    parts: List[dict] = []
    translated = metadata_filters_to_core_filter(filters)
    if translated is not None:
        parts.append(translated["condition"])
    for field, ids in (("node_id", node_ids), ("ref_doc_id", doc_ids)):
        if ids:
            parts.append(conditions.member(field, list(ids), exact=False))
    return conditions.as_filter(conditions.all_of(parts)) if parts else None


def designates_nothing(node_ids: Optional[Sequence[str]]) -> bool:
    """Whether ``node_ids`` was given and is empty.

    For ``get_nodes`` and ``delete_nodes`` the ids are the caller's own
    designation, and an empty one designates no node — unlike the empty
    list LlamaIndex's retriever puts in every query.
    """
    return node_ids is not None and len(node_ids) == 0


def query_filter(query: Any) -> Optional[dict]:
    """The engine filter of ``query``: ``filters`` and ``doc_ids``.

    ``node_ids`` is not read: see the module docstring.
    """
    return nodes_filter(getattr(query, "filters", None), None, getattr(query, "doc_ids", None))


def require_embedding(query: Any, mode: str) -> List[float]:
    """The query's embedding, which a dense or hybrid search cannot do without."""
    embedding = getattr(query, "query_embedding", None)
    if embedding is None:
        raise ValueError(
            f"A query in mode {mode!r} needs VectorStoreQuery.query_embedding; "
            "mode 'text_search' is the one that runs on query_str alone"
        )
    return embedding


def require_query_str(query: Any, mode: str) -> str:
    """The query's text, which a text or hybrid search cannot do without."""
    query_str = getattr(query, "query_str", None)
    if not query_str:
        raise ValueError(f"A query in mode {mode!r} needs VectorStoreQuery.query_str")
    return query_str
