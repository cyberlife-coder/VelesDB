"""Graph and VelesQL query operation mixins for VelesDBVectorStore.

Contains query/graph methods extracted from vectorstore.py to keep
file size under the 500 NLOC limit (US-005).
"""

from __future__ import annotations

from typing import Any, List, Optional

from langchain_core.documents import Document

from velesdb_common.arguments import refuse_unknown_kwargs
from velesdb_common.statements import MATCH_ONLY, SELECT_AND_MATCH, admit_read_statement
from velesdb_common.graph_ops_base import MATCH_OPTIONS, GraphOpsBase
from langchain_velesdb._common import query_row_to_doc
from langchain_velesdb.security import validate_query


class GraphOpsMixin(GraphOpsBase):
    """Mixin providing VelesQL query and graph operations for VelesDBVectorStore.

    Expects the host class to provide:
        - ``self._open_existing_collection()``: The stored collection, or
          ``None``; never creates one
    """

    def query(
        self,
        query_str: str,
        params: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Document]:
        """Execute a VelesQL query.

        VelesQL is a SQL-like query language for vector search.

        Args:
            query_str: VelesQL query string.
            params: Optional dict of query parameters.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of Documents matching the query. An aggregate (``COUNT``,
            ``SUM``, ``AVG``, ``MIN``, ``MAX`` or ``GROUP BY``) returns one
            Document per row of values — one without ``GROUP BY``, one per
            group with it — whose ``metadata`` is the row and whose
            ``page_content`` lists it as ``column: value`` lines
            (:meth:`aggregate` returns the rows themselves).

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement does not parse, is neither a ``SELECT`` nor
                a ``MATCH`` (a write or a schema change — those run through
                ``Database.execute_query`` — ``SELECT EDGES``, an
                ``EXPLAIN``), may read another collection than the store's
                (:func:`velesdb_common.statements.admit_collections`),
                holds a ``--`` this binding cannot read, selects a column
                named like an aggregate that this binding cannot classify,
                or its ``params`` hold ``_collection``.
            RuntimeError: If the statement is an aggregate and the
                installed ``velesdb`` answers it with points (the
                published 8.2.0 wheel does).
        """
        refuse_unknown_kwargs("query", kwargs)
        _kind, results = self._run_statement("query", query_str, params, SELECT_AND_MATCH)
        return [query_row_to_doc(result) for result in results]

    def match_query(
        self,
        query_str: str,
        params: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Document]:
        """Execute a MATCH query and convert results to LangChain Documents.

        Args:
            query_str: MATCH query string.
            params: Optional dict of query parameters.
            **kwargs: ``vector`` and ``threshold``, forwarded to the
                engine's ``match_query``. Any other keyword is a
                ``TypeError``.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement does not parse, is not a ``MATCH`` (a
                ``SELECT`` is named with the method that runs it; a write,
                a schema change, ``SELECT EDGES``, an ``EXPLAIN``), may
                read another collection than the store's (a ``MATCH`` node
                annotation naming another collection, a subquery), holds a
                ``--`` this binding cannot read, or its ``params`` hold
                ``_collection``, which never changes the collection it reads.
        """
        refuse_unknown_kwargs("match_query", kwargs, MATCH_OPTIONS)
        validate_query(query_str)
        admit_read_statement(
            "match_query", query_str, self.collection_name, params, runs=MATCH_ONLY, selects_with=self._SELECTS_WITH
        )
        collection = self._statement_collection()
        results = collection.match_query(query_str, params=params, **kwargs)
        documents: List[Document] = []
        for result in results:
            projected = result.get("projected", {})
            bindings = result.get("bindings", {})
            page_content = str(projected if projected else bindings)
            documents.append(Document(page_content=page_content, metadata=result))
        return documents
