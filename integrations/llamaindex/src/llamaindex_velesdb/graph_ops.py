"""Graph and VelesQL query operation mixins for VelesDBVectorStore.

Contains query/graph methods extracted from vectorstore.py to keep
file size under the 500 NLOC limit (US-006).
"""

from __future__ import annotations

from typing import Any, List, Optional

from llama_index.core.schema import TextNode
from llama_index.core.vector_stores.types import VectorStoreQueryResult

from velesdb_common.aggregates import is_aggregate_row
from velesdb_common.arguments import refuse_unknown_kwargs
from velesdb_common.graph_ops_base import GraphOpsBase
from llamaindex_velesdb.security import validate_query

# What ``match_query`` forwards to the engine from ``**kwargs``.
_MATCH_OPTIONS = ("vector", "threshold")


class GraphOpsMixin(GraphOpsBase):
    """Mixin providing VelesQL query and graph operations for VelesDBVectorStore.

    Expects the host class to provide:
        - ``self._open_existing_collection()``: The stored collection, or
          ``None``; never creates one
    """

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
            ValueError: If the query is an aggregate (``COUNT``, ``SUM``,
                ``AVG``, ``MIN``, ``MAX`` or ``GROUP BY``): its rows are
                values, not nodes with a similarity. Read them with
                ``store.client.execute_query(query_str, params)``, which
                returns them as dicts.
        """
        refuse_unknown_kwargs("velesql", kwargs)
        validate_query(query_str)
        collection = self._open_existing_collection()
        if collection is None:
            return VectorStoreQueryResult(nodes=[], similarities=[], ids=[])
        results = collection.query(query_str, params)
        if any(is_aggregate_row(result) for result in results):
            raise ValueError(
                "velesql() returns nodes, and an aggregate (COUNT, SUM, AVG, MIN, "
                "MAX or GROUP BY) returns rows of values: read them with "
                "store.client.execute_query(query_str, params)"
            )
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
        """
        refuse_unknown_kwargs("match_query", kwargs, _MATCH_OPTIONS)
        validate_query(query_str)
        collection = self._open_existing_collection()
        if collection is None:
            return VectorStoreQueryResult(nodes=[], similarities=[], ids=[])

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
