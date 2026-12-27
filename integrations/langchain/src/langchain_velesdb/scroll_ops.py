"""Scroll / cursor-paginated iteration for VelesDBVectorStore.

Extracted from ``vectorstore.py`` to keep each file under the 500 NLOC limit.
"""

from __future__ import annotations

import logging
from typing import List, Optional

from langchain_core.documents import Document

# Imported under the historical private name: ``vectorstore`` re-exports it and
# the parity tests import/monkeypatch it. Implementation lives in
# velesdb_common.scroll (shared with the LlamaIndex integration).
from velesdb_common.scroll import scroll_one_batch as _scroll_one_batch
from velesdb_common.filters import given_filter

logger = logging.getLogger(__name__)


class ScrollOpsMixin:
    """Mixin that adds cursor-paginated ``scroll()`` to the vector store.

    Depends on ``self._open_existing_collection()`` returning the stored
    ``velesdb.Collection`` or ``None``
    and on ``self._to_document()`` accepting a raw VelesDB result dict.
    """

    def scroll(
        self,
        cursor: Optional[int] = None,
        batch_size: Optional[int] = None,
        filter: Optional[dict] = None,  # pylint: disable=redefined-builtin  # public API kwarg name, cannot rename without breaking callers
    ) -> tuple:
        """Return one batch of Documents and the next cursor for pagination.

        Iterates the collection in insertion-ID order.  Callers advance through
        the full dataset by passing the returned cursor back on the next call:

        .. code-block:: python

            cursor = None
            while True:
                docs, cursor = store.scroll(cursor=cursor, batch_size=200)
                if not docs:
                    break
                process(docs)

        Args:
            cursor: Opaque integer cursor returned by a previous call, or
                ``None`` to start from the beginning.
            batch_size: Maximum number of documents per batch.  Defaults to the
                engine's own page: 100, or the database's
                ``search.max_results`` when that is lower.
            filter: Optional payload filter dict forwarded to the native SDK.

        Returns:
            A ``(docs, next_cursor)`` tuple where *docs* is a list of
            :class:`~langchain_core.documents.Document` objects and
            *next_cursor* is an ``int`` to pass on the next call, or ``None``
            when the collection is exhausted.
        """
        filter = given_filter(filter)
        collection = self._open_existing_collection()  # type: ignore[attr-defined]
        if collection is None:
            return [], None
        raw_batch, next_cursor = _scroll_one_batch(collection, cursor, batch_size, filter)
        docs: List[Document] = [self._to_document(pt) for pt in raw_batch]  # type: ignore[attr-defined]
        return docs, next_cursor
