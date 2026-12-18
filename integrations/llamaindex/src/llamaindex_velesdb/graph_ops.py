"""Graph and VelesQL query operation mixins for VelesDBVectorStore.

Contains query/graph methods extracted from vectorstore.py to keep
file size under the 500 NLOC limit (US-006).
"""

from __future__ import annotations

from typing import Any, List, Optional

from llama_index.core.schema import TextNode
from llama_index.core.vector_stores.types import VectorStoreQueryResult

from velesdb_common.statements import (
    AGGREGATE,
    MATCH_ONLY,
    SELECT_AND_MATCH,
    admit_read_statement,
)
from velesdb_common.arguments import refuse_unknown_kwargs
from velesdb_common.graph_ops_base import MATCH_OPTIONS, GraphOpsBase
from llamaindex_velesdb.security import validate_query


class GraphOpsMixin(GraphOpsBase):
    """Mixin providing VelesQL query and graph operations for VelesDBVectorStore.

    Expects the host class to provide:
        - ``self._open_existing_collection()``: The stored collection, or
          ``None``; never creates one
    """

    #: This store runs a ``SELECT`` that returns points through ``velesql()``.
    _SELECTS_WITH = "velesql"

    def velesql(
        self,
        query_str: str,
        params: Optional[dict] = None,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Execute a VelesQL query.

        Args:
            query_str: VelesQL query string.
            params: Optional dict of query parameters.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query result with nodes and similarities. Scores are read in the
            collection metric's direction, the direction of a ``NEAR`` score;
            the score of a ``USING FUSION`` / ``NEAR_FUSED`` statement is not
            told apart from it.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement is an aggregate (``COUNT``, ``SUM``, ``AVG``,
                ``MIN``, ``MAX`` or ``GROUP BY`` — a ``GROUP BY`` on a
                vector search is a grouped search, which runs here), whose
                rows are values, not nodes with a similarity —
                :meth:`aggregate` returns them; does not parse; is neither
                a ``SELECT`` nor a ``MATCH`` (a write or a schema change —
                those run through ``Database.execute_query`` — ``SELECT
                EDGES``, an ``EXPLAIN``); may read another collection than
                the store's
                (:func:`velesdb_common.statements.admit_collections`);
                holds a ``--`` this binding cannot read; selects a column
                named like an aggregate that this binding cannot classify;
                or its ``params`` hold ``_collection``.
        """
        refuse_unknown_kwargs("velesql", kwargs)
        validate_query(query_str)
        statement = admit_read_statement(
            "velesql", query_str, self.collection_name, params, runs=SELECT_AND_MATCH, selects_with=self._SELECTS_WITH
        )
        if statement.kind == AGGREGATE:
            raise ValueError(
                "velesql() runs SELECT and MATCH statements that return nodes, and this one is "
                "an aggregate (COUNT, SUM, AVG, MIN, MAX or GROUP BY), whose rows are values: "
                "run it through aggregate()"
            )
        _kind, results = self._run_statement("velesql", query_str, params, SELECT_AND_MATCH)
        return self._build_query_result(
            results, higher_is_better=self._metric_higher_is_better()
        )

    def match_query(
        self,
        query_str: str,
        params: Optional[dict] = None,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Execute a MATCH query and convert results to VectorStoreQueryResult.

        Args:
            query_str: MATCH query string.
            params: Optional dict of query parameters.
            **kwargs: ``vector`` and ``threshold``, forwarded to the
                engine's ``match_query``. Any other keyword is a
                ``TypeError``.

        Returns:
            Query result with nodes and similarities.

        Raises:
            SecurityError: If query fails validation.
            ValueError: If the store's collection does not exist yet, or
                the statement does not parse, is not a ``MATCH`` (a
                ``SELECT`` is named with the method that runs it; a write,
                a schema change, ``SELECT EDGES``, an ``EXPLAIN``), may
                read another collection than the store's (a ``MATCH`` node
                annotation naming another collection, a subquery), holds a
                ``--`` this binding cannot read, or its ``params`` hold
                ``_collection``, which would run it on another collection.
        """
        refuse_unknown_kwargs("match_query", kwargs, MATCH_OPTIONS)
        validate_query(query_str)
        admit_read_statement(
            "match_query", query_str, self.collection_name, params, runs=MATCH_ONLY, selects_with=self._SELECTS_WITH
        )
        collection = self._statement_collection()
        results = collection.match_query(query_str, params=params, **kwargs)
        nodes: List[TextNode] = []
        similarities: List[float] = []
        ids: List[str] = []

        for result in results:
            node_id = str(result.get("node_id", ""))
            projected = result.get("projected", {})
            bindings = result.get("bindings", {})
            text = str(projected if projected else bindings)
            score = float(result.get("score", 0.0) or 0.0)
            nodes.append(TextNode(text=text, id_=node_id, metadata=result))
            similarities.append(score)
            ids.append(node_id)

        return VectorStoreQueryResult(nodes=nodes, similarities=similarities, ids=ids)
