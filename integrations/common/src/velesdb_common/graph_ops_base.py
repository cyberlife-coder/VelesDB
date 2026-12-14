"""Shared VelesQL operation base for VelesDB Python integrations.

Provides ``explain`` — a method whose implementation is identical in both
the LangChain and LlamaIndex ``GraphOpsMixin`` classes.

Host classes must expose:
    - ``self._open_existing_collection()`` — the stored collection or ``None``
      (:class:`velesdb_common.collection_admin.CollectionAdminMixin`).
"""

from __future__ import annotations

from typing import Any

from velesdb_common.security import validate_query


class GraphOpsBase:
    """Base mixin providing shared VelesQL explain for both adapters.

    Expects the host class to provide:
        - ``self._open_existing_collection()`` — the stored collection or
          ``None``.
    """

    def explain(
        self,
        query_str: str,
        **kwargs: Any,
    ) -> dict:
        """Get the query execution plan for a VelesQL query.

        Args:
            query_str: VelesQL query string.
            **kwargs: Additional arguments.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the collection is not initialized.
        """
        validate_query(query_str)
        collection = self._open_existing_collection()
        if collection is None:
            raise ValueError("Collection not initialized. Add documents first.")
        return collection.explain(query_str)

    def explain_query(self, query_str: str, **kwargs: Any) -> dict:
        """Get the query execution plan for a VelesQL query.

        Alias for ``explain()`` with a more discoverable name.

        Args:
            query_str: VelesQL query string.
            **kwargs: Additional arguments.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the collection is not initialized.
        """
        return self.explain(query_str, **kwargs)
