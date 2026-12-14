"""Shared VelesQL operation base for VelesDB Python integrations.

Provides ``explain`` — a method whose implementation is identical in both
the LangChain and LlamaIndex ``GraphOpsMixin`` classes — and the one rule
for a statement on a store that holds no collection yet.

Host classes must expose:
    - ``self._open_existing_collection()`` — the stored collection or ``None``
      (:class:`velesdb_common.collection_admin.CollectionAdminMixin`).
    - ``self.collection_name`` — the name of the store's collection.
"""

from __future__ import annotations

from typing import Any

from velesdb_common.arguments import refuse_unknown_kwargs
from velesdb_common.security import validate_query

# What an adapter's ``match_query`` forwards to the engine from ``**kwargs``.
MATCH_OPTIONS = ("vector", "threshold")


class GraphOpsBase:
    """Base mixin providing shared VelesQL explain for both adapters.

    Expects the host class to provide:
        - ``self._open_existing_collection()`` — the stored collection or
          ``None``.
        - ``self.collection_name`` — the name of the store's collection.
    """

    def _statement_collection(self) -> Any:
        """The stored collection a VelesQL statement runs on.

        A search on a store with no collection finds nothing; a statement
        has no such answer — ``SELECT COUNT(*)`` on a collection that does
        not exist is not zero rows — so every adapter method that runs one
        goes through here and raises the same error.

        Raises:
            ValueError: If the store's collection does not exist yet.
        """
        collection = self._open_existing_collection()  # type: ignore[attr-defined]
        if collection is None:
            name = self.collection_name  # type: ignore[attr-defined]
            raise ValueError(
                f"Collection {name!r} does not exist: a VelesQL statement needs a "
                "stored collection to run on. Write to the store first."
            )
        return collection

    def explain(
        self,
        query_str: str,
        **kwargs: Any,
    ) -> dict:
        """Get the query execution plan for a VelesQL query.

        Args:
            query_str: VelesQL query string.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet.
        """
        refuse_unknown_kwargs("explain", kwargs)
        validate_query(query_str)
        return self._statement_collection().explain(query_str)

    def explain_query(self, query_str: str, **kwargs: Any) -> dict:
        """Get the query execution plan for a VelesQL query.

        Alias for ``explain()`` with a more discoverable name.

        Args:
            query_str: VelesQL query string.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet.
        """
        refuse_unknown_kwargs("explain_query", kwargs)
        return self.explain(query_str)
