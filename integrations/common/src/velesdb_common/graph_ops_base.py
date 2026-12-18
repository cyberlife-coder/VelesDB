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
    CHANGES,
    READ,
    SELECT_AND_MATCH,
    SELECT_ONLY,
    Statement,
    admit_read_statement,
    run_admitted_statement,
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

    #: The store's method that runs a ``SELECT`` that returns points, named
    #: when a method is handed one it does not run.
    _SELECTS_WITH = "query"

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

    def _admitted(self, method: str, query_str: str, params: Optional[dict], runs: Tuple[str, ...]) -> Statement:
        """Validate ``query_str`` and admit it for ``method``, before the
        store's collection is looked up: a statement the store never runs is
        refused as such, whether or not the collection exists
        (:func:`velesdb_common.statements.admit_read_statement`: a write, a
        schema change, a statement of a kind ``method`` does not run,
        another collection's name)."""
        validate_query(query_str)
        name = self.collection_name  # type: ignore[attr-defined]
        return admit_read_statement(method, query_str, name, params, runs=runs, selects_with=self._SELECTS_WITH)

    def _run_admitted(self, method: str, statement: Statement, query_str: str, params: Optional[dict]) -> List[dict]:
        """Run an admitted statement on the store's collection, which must exist."""
        return run_admitted_statement(self._statement_collection(), statement, query_str, params, method=method)

    def _run_statement(
        self, method: str, query_str: str, params: Optional[dict], runs: Tuple[str, ...]
    ) -> Tuple[str, List[dict]]:
        """Admit, then run, a read statement for ``method``; its kind and rows.

        Every adapter method that hands a caller's statement to the engine
        goes through :meth:`_admitted` first, then :meth:`_run_admitted`.
        """
        statement = self._admitted(method, query_str, params, runs)
        return statement.kind, self._run_admitted(method, statement, query_str, params)

    def aggregate(
        self, query_str: str, params: Optional[dict] = None, **kwargs: Any
    ) -> List[dict]:
        """Run an aggregate statement and return its rows of values.

        Args:
            query_str: A ``SELECT`` with ``COUNT``, ``SUM``, ``AVG``,
                ``MIN``, ``MAX`` or ``GROUP BY`` (a ``GROUP BY`` on a
                vector search is a grouped search, which returns points).
            params: Optional dict of query parameters.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            One dict of the aggregate's values, or one per group:
            ``[{"count": 3}]``, ``[{"cat": "a", "count": 2}, ...]``.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the statement does not parse, is not a
                ``SELECT`` (a ``MATCH``, a write, a schema change,
                ``SELECT EDGES``, an ``EXPLAIN``), may read another
                collection, holds a ``--`` this binding cannot read, selects
                a column named like an aggregate that this binding cannot
                classify (refused before it runs), its ``params`` hold
                ``_collection``, or it returns points (a ``GROUP BY`` on a
                vector search included) — each before the collection is
                looked up — or if the store's collection does not exist yet.
            RuntimeError: If the installed ``velesdb`` answers the
                statement with points (the published 8.2.0 wheel answers
                every aggregate so).
        """
        refuse_unknown_kwargs("aggregate", kwargs)
        statement = self._admitted("aggregate", query_str, params, SELECT_ONLY)
        if statement.kind == READ:
            what = (
                "a GROUP BY on a vector search is a grouped search, which returns points"
                if statement.grouped
                else "this one returns points"
            )
            raise ValueError(
                "aggregate() runs SELECT statements that aggregate (COUNT, SUM, AVG, MIN, MAX "
                f"or GROUP BY) only, and {what}: {CHANGES['another kind'].format(method=self._SELECTS_WITH)}"
            )
        return self._run_admitted("aggregate", statement, query_str, params)

    def explain(
        self,
        query_str: str,
        **kwargs: Any,
    ) -> dict:
        """Get the query execution plan for a VelesQL query.

        Args:
            query_str: A ``SELECT`` or ``MATCH`` statement.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement does not parse, is neither a ``SELECT`` nor
                a ``MATCH`` (a write, a schema change, ``SELECT EDGES``),
                is itself an ``EXPLAIN``, may read another collection, or
                holds a ``--`` this binding cannot read.
        """
        refuse_unknown_kwargs("explain", kwargs)
        return self._explain("explain", query_str)

    def explain_query(self, query_str: str, **kwargs: Any) -> dict:
        """Get the query execution plan for a VelesQL query.

        Alias for ``explain()`` with a more discoverable name; its
        statement, plan and refusals are ``explain()``'s, each refusal
        naming ``explain_query()``.

        Args:
            query_str: A ``SELECT`` or ``MATCH`` statement.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query execution plan dict.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement does not parse, is neither a ``SELECT`` nor
                a ``MATCH`` (a write, a schema change, ``SELECT EDGES``),
                is itself an ``EXPLAIN``, may read another collection, or
                holds a ``--`` this binding cannot read.
        """
        refuse_unknown_kwargs("explain_query", kwargs)
        return self._explain("explain_query", query_str)

    def _explain(self, method: str, query_str: str) -> dict:
        """The plan of ``query_str``, admitted for ``method`` (its refusals name it)."""
        validate_query(query_str)
        name = self.collection_name  # type: ignore[attr-defined]
        admit_read_statement(
            method, query_str, name, runs=SELECT_AND_MATCH, selects_with=self._SELECTS_WITH, classifies=False
        )
        return self._statement_collection().explain(query_str)
