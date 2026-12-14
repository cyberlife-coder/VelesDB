"""Internal helpers shared across the langchain_velesdb package.

Not part of the public API — import from the top-level package instead.
"""

from __future__ import annotations

import logging
from typing import Any, List, Tuple

from langchain_core.documents import Document

# Re-export shared helpers so existing intra-package imports keep working.
from velesdb_common.aggregates import is_aggregate_row
from velesdb_common.ids import make_initial_id_counter  # noqa: F401
from velesdb_common.graph import (  # noqa: F401
    build_graph_rest_payload,
    is_timeout_exception,
    open_native_graph,
    parse_graph_traverse_results,
)

__all__ = [
    "make_initial_id_counter", "build_graph_rest_payload",
    "is_timeout_exception", "open_native_graph", "parse_graph_traverse_results",
    "result_to_doc", "validate_queries_batch", "open_database",
    "query_row_to_doc",
]

logger = logging.getLogger(__name__)


def open_database(path: str, config: Any = None) -> Any:
    """Open a :class:`velesdb.Database`, forwarding ``config`` only when set.

    ``config`` is an opaque pass-through of ``velesdb.VelesConfigOptions``:
    whatever the caller provides is handed to the binding verbatim.  When
    ``config`` is ``None`` the call is identical to the historical
    ``velesdb.Database(path)`` so default behaviour never changes.

    Args:
        path: Filesystem path to the VelesDB database directory.
        config: Optional ``velesdb.VelesConfigOptions`` applied at open time.

    Returns:
        An open ``velesdb.Database`` handle.
    """
    import velesdb

    if config is not None:
        return velesdb.Database(path, config=config)
    return velesdb.Database(path)


# ---------------------------------------------------------------------------
# Result conversion helpers
# ---------------------------------------------------------------------------

# The payload fields the store writes itself: the document's text and the id
# it was written under. Everything else in a payload is the caller's metadata.
TEXT_FIELD = "text"
ID_FIELD = "_doc_id"


def result_to_doc(result: dict) -> Document:
    """The Document a stored point holds — the inverse of the write.

    ``Document.id`` is the id the document was written under (the
    ``_doc_id`` payload field). A point written before the store kept that
    id, or by another client, has none: its id is the decimal of its point
    id, which every method of the store accepts back as the same point.

    Args:
        result: A raw VelesDB result dict: a ``"payload"`` and the numeric
            point ``"id"``.

    Returns:
        A Document whose ``metadata`` is every payload field but the two
        the store writes itself.
    """
    payload = result.get("payload") or {}
    metadata = {k: v for k, v in payload.items() if k not in (TEXT_FIELD, ID_FIELD)}
    doc_id = payload.get(ID_FIELD)
    if doc_id is None and result.get("id") is not None:
        doc_id = str(result["id"])
    return Document(id=doc_id, page_content=payload.get(TEXT_FIELD, ""), metadata=metadata)


def query_row_to_doc(row: dict) -> Document:
    """Convert one row of ``Collection.query`` to a LangChain Document.

    A point becomes the Document its payload holds
    (:func:`result_to_doc`). An aggregate's row — ``COUNT``, ``SUM``,
    ``AVG``, ``MIN``, ``MAX`` or a ``GROUP BY`` group, one dict of values —
    becomes a Document whose ``metadata`` is that row and whose
    ``page_content`` lists it as ``column: value`` lines, the way LangChain's
    SQL loaders render a result row: ``{"cat": "a", "count": 3}`` reads
    ``"cat: a\ncount: 3"``.
    """
    if is_aggregate_row(row):
        text = "\n".join(f"{column}: {value}" for column, value in row.items())
        return Document(page_content=text, metadata=dict(row))
    return result_to_doc(row)


def _results_to_docs(results: List[dict]) -> List[Document]:
    """Convert a list of search result dicts to Documents."""
    return [result_to_doc(r) for r in results]


def _results_to_docs_with_score(results: List[dict]) -> List[Tuple[Document, float]]:
    """Convert a list of search result dicts to (Document, score) tuples."""
    return [(result_to_doc(r), r.get("score", 0.0)) for r in results]


# ---------------------------------------------------------------------------
# Batch query validation
# ---------------------------------------------------------------------------

def validate_queries_batch(
    queries: List[str],
    *,
    validate_k_fn: Any,
    validate_batch_size_fn: Any,
    validate_text_fn: Any,
    k: int,
) -> None:
    """Validate a batch of search queries and the common k / batch-size params.

    Extracted from the three identical guard blocks that appear in
    ``batch_search``, ``batch_search_with_score``, and ``multi_query_search*``
    in ``search_ops.py``.

    Args:
        queries: List of query strings to validate.
        validate_k_fn: The ``validate_k`` callable from the security module.
        validate_batch_size_fn: The ``validate_batch_size`` callable.
        validate_text_fn: The ``validate_text`` callable.
        k: The top-k value to validate.
    """
    validate_k_fn(k)
    validate_batch_size_fn(len(queries))
    for q in queries:
        validate_text_fn(q)
