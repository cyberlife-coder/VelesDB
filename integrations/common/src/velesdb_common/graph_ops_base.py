"""Shared VelesQL operation base for VelesDB Python integrations.

Provides ``explain`` and ``aggregate`` — methods whose implementation is
identical in both the LangChain and LlamaIndex ``GraphOpsMixin`` classes —
the one rule for a statement on a store that holds no collection yet, and
the one path a statement takes to the engine (:mod:`velesdb_common.statements`).

Host classes must expose:
    - ``self._open_existing_collection()`` — the stored collection or ``None``
      (:class:`velesdb_common.collection_admin.CollectionAdminMixin`).
    - ``self.collection_name`` — the name of the store's collection.
"""

from __future__ import annotations

from typing import Any, List, Optional, Tuple

from velesdb_common.arguments import refuse_unknown_kwargs
from velesdb_common.security import validate_query
from velesdb_common.statements import (
    AGGREGATE,
    SELECT_AND_MATCH,
    SELECT_ONLY,
    admit_read_statement,
    run_read_statement,
)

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

    def _run_statement(
        self, method: str, query_str: str, params: Optional[dict], runs: Tuple[str, ...]
    ) -> Tuple[str, List[dict]]:
        """Run a read statement for ``method`` and return its kind and rows.

        Every adapter method that hands a caller's statement to the engine
        goes through here: the statement is validated, the store's
        collection must exist, and
        :func:`velesdb_common.statements.run_read_statement` refuses a
        write, a schema change, a statement of a kind ``method`` does not
        run (``runs``) and another collection's name.
        """
        validate_query(query_str)
        collection = self._statement_collection()
        name = self.collection_name  # type: ignore[attr-defined]
        return run_read_statement(collection, name, query_str, params, method=method, runs=runs)

    def aggregate(
        self, query_str: str, params: Optional[dict] = None, **kwargs: Any
    ) -> List[dict]:
        """Run an aggregate statement and return its rows of values.

        Args:
            query_str: A ``SELECT`` with ``COUNT``, ``SUM``, ``AVG``,
                ``MIN``, ``MAX`` or ``GROUP BY``.
            params: Optional dict of query parameters.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            One dict of the aggregate's values, or one per group:
            ``[{"count": 3}]``, ``[{"cat": "a", "count": 2}, ...]``.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement is not an aggregate on this collection.
            RuntimeError: If the installed ``velesdb`` answers an
                aggregate with points (the published 8.2.0 wheel does).
        """
        refuse_unknown_kwargs("aggregate", kwargs)
        validate_query(query_str)
        name = self.collection_name  # type: ignore[attr-defined]
        if admit_read_statement("aggregate", query_str, name, params, runs=SELECT_ONLY).kind != AGGREGATE:
            raise ValueError(
                "aggregate() runs COUNT, SUM, AVG, MIN, MAX and GROUP BY "
                "statements, and this one returns points"
            )
        return self._run_statement("aggregate", query_str, params, SELECT_ONLY)[1]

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
            ValueError: If the store's collection does not exist yet, or the
                statement is refused as ``query()`` and ``match_query()``
                refuse it (:func:`velesdb_common.statements.admit_read_statement`:
                a write, a schema change, neither a ``SELECT`` nor a
                ``MATCH``, ``SELECT EDGES``, another collection), or is
                itself an ``EXPLAIN``.
        """
        refuse_unknown_kwargs("explain", kwargs)
        validate_query(query_str)
        name = self.collection_name  # type: ignore[attr-defined]
        admit_read_statement("explain", query_str, name, runs=SELECT_AND_MATCH)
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
            ValueError: If the store's collection does not exist yet, or the
                statement is refused as ``query()`` and ``match_query()``
                refuse it (:func:`velesdb_common.statements.admit_read_statement`:
                a write, a schema change, neither a ``SELECT`` nor a
                ``MATCH``, ``SELECT EDGES``, another collection), or is
                itself an ``EXPLAIN``.
        """
        refuse_unknown_kwargs("explain_query", kwargs)
        return self.explain(query_str)
