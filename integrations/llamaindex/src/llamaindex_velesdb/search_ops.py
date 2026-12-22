"""Search operation mixins for VelesDBVectorStore.

Contains all search/query methods extracted from vectorstore.py to keep
file size under the 500 NLOC limit (US-006).
"""

from __future__ import annotations

import logging
from typing import Any, List, Optional

from llama_index.core.vector_stores.types import (
    VectorStoreQuery,
    VectorStoreQueryResult,
)

from velesdb_common.arguments import refuse_unknown_kwargs, validate_score_threshold
from velesdb_common.fusion import build_fusion_strategy as _build_fusion_strategy_fn
from velesdb_common.scores import fused_higher_is_better
from velesdb_common.search import resolve_search_quality, vector_search
from velesdb_common.statements import (
    quote_column,
    quote_identifier,
    require_own_collection,
)

from llamaindex_velesdb.query_contract import (
    DENSE_OPTIONS,
    query_filter,
    query_mode,
    refuse_unread_fields,
    require_embedding,
    require_query_str,
)
from llamaindex_velesdb.security import (
    validate_k,
    validate_text,
    validate_batch_size,
    validate_weight,
    validate_sparse_vector,
    validate_query,
    validate_collection_name,
    validate_column_name,
)


logger = logging.getLogger(__name__)


def _empty_result() -> VectorStoreQueryResult:
    return VectorStoreQueryResult(nodes=[], similarities=[], ids=[])


def _filter_by_threshold(
    result: VectorStoreQueryResult,
    score_threshold: float,
) -> VectorStoreQueryResult:
    """Return a new result containing only entries at or above the threshold."""
    kept = [
        index
        for index, score in enumerate(result.similarities or [])
        if score >= score_threshold
    ]
    return VectorStoreQueryResult(
        nodes=_picked(result.nodes, kept),
        similarities=_picked(result.similarities, kept),
        ids=_picked(result.ids, kept),
    )


def _picked(values: Optional[list], indexes: List[int]) -> list:
    return [values[index] for index in indexes] if values else []


def _dense_query_plan(query: VectorStoreQuery) -> dict:
    """One ``batch_search`` entry for ``query``; refuses what a batch cannot run."""
    mode = query_mode(query)
    if mode != "default":
        raise ValueError(
            f"batch_query runs dense queries only; a query has mode {mode!r}. "
            "Run it through query()."
        )
    refuse_unread_fields(query, mode)
    validate_k(query.similarity_top_k)
    search = {
        "vector": require_embedding(query, mode),
        "top_k": query.similarity_top_k,
    }
    core_filter = query_filter(query)
    if core_filter is not None:
        search["filter"] = core_filter
    return search


class SearchOpsMixin:
    """Mixin providing all search and query operations for VelesDBVectorStore.

    Expects the host class to provide:
        - ``self._open_existing_collection()``: The stored collection, or
          ``None``; never creates one
        - ``self._stored_collection(dimension)``: The same, refusing a vector
          of another dimension than the stored one
        - ``self._build_query_result(results, higher_is_better=...)``: Converts
          result dicts to VectorStoreQueryResult, given the direction of
          their scores
        - ``self._metric_higher_is_better()``: The direction of a raw
          single-metric score on this store

    Every search path states the direction of the scores it returns, because
    it is not always the metric's: BM25, RRF and relative-score fusion are
    higher-is-better under every metric, while average, maximum and weighted
    fusion keep a distance metric's units (velesdb-core's
    ``FusionStrategy::fused_direction``).
    """

    def query(
        self,
        query: VectorStoreQuery,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Query the vector store.

        Every field of ``query`` but ``node_ids`` is read or the query is
        refused (:mod:`llamaindex_velesdb.query_contract`):

        * ``mode`` — ``DEFAULT`` (dense), ``HYBRID`` (dense + BM25 on
          ``query_str``, ``alpha`` as the vector weight, ``hybrid_top_k``
          results when set) or ``TEXT_SEARCH`` (BM25 on ``query_str``);
        * ``filters`` and ``doc_ids`` restrict the query together, in every
          mode;
        * ``node_ids`` restricts nothing: ``VectorStoreIndex.as_retriever()``
          fills it with a partial list for a store that keeps the text, and
          the store cannot tell that list from a caller's restriction, so a
          caller's ``node_ids`` is not honoured either. A filter on the
          ``node_id`` key restricts a query to given nodes.

        Args:
            query: The query.
            **kwargs: In the default mode, ``sparse_vector`` and
                ``sparse_index_name`` (dense + sparse search) and
                ``search_quality`` (a quality preset for this query). The
                text modes read none.

        Returns:
            Query result with nodes and similarities.

        Raises:
            ValueError: For an unsupported mode, a field the mode does not
                read, a missing ``query_embedding`` / ``query_str``, or a
                ``similarity_top_k`` below 1.
            TypeError: For a keyword argument the mode does not read.
            SecurityError: If parameters fail validation.
        """
        mode = query_mode(query)
        refuse_unread_fields(query, mode)
        if mode == "default":
            refuse_unknown_kwargs("query", kwargs, DENSE_OPTIONS)
            return self._dense_query(query, kwargs)
        refuse_unknown_kwargs("query", kwargs, when=f"in mode {mode!r}")
        return self._text_mode_query(query, mode)

    def _dense_query(self, query: VectorStoreQuery, options: dict) -> VectorStoreQueryResult:
        """The default mode: a dense search, fused with a sparse one if asked."""
        embedding = require_embedding(query, "default")
        validate_k(query.similarity_top_k)
        sparse_vector = options.get("sparse_vector")
        if sparse_vector is not None:
            validate_sparse_vector(sparse_vector)
        quality = resolve_search_quality(
            options.get("search_quality"),
            getattr(self, "_search_quality", None),
            sparse_vector,
        )
        core_filter = query_filter(query)
        collection = self._stored_collection(len(embedding))
        if collection is None:
            return _empty_result()
        # The dispatch is velesdb_common.search's, shared with the LangChain
        # store: quality and sparse vector apply next to a filter, and an
        # engine failure propagates instead of a dense-only answer.
        results, fused = vector_search(
            collection, embedding, query.similarity_top_k,
            metadata_filter=core_filter,
            search_quality=quality,
            sparse_vector=sparse_vector,
            sparse_index_name=options.get("sparse_index_name"),
        )
        higher_is_better = fused or self._metric_higher_is_better()
        return self._build_query_result(results, higher_is_better=higher_is_better)

    def _text_mode_query(self, query: VectorStoreQuery, mode: str) -> VectorStoreQueryResult:
        """The ``TEXT_SEARCH`` and ``HYBRID`` modes, on ``query.query_str``."""
        query_str = require_query_str(query, mode)
        core_filter = query_filter(query)
        if mode == "text_search":
            return self._text_search(query_str, query.similarity_top_k, core_filter)
        top_k = query.similarity_top_k if query.hybrid_top_k is None else query.hybrid_top_k
        vector_weight = 0.5 if query.alpha is None else query.alpha
        return self._hybrid_search(
            query_str, require_embedding(query, mode), top_k, vector_weight, core_filter
        )

    def query_with_score_threshold(
        self,
        query: VectorStoreQuery,
        score_threshold: float = 0.0,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Query, keeping the results whose similarity is at or above a threshold.

        The similarities compared are the ones :meth:`query` returns:
        higher is closer under every metric (a distance ``d`` is returned
        as ``1 / (1 + d)``). Every threshold is applied, ``0.0`` and negative
        ones included — under ``dot`` or ``cosine`` a similarity can be
        negative.

        Args:
            query: Vector store query with embedding and parameters.
            score_threshold: Minimum similarity. Defaults to ``0.0``.
            **kwargs: As for :meth:`query`.

        Returns:
            Query result with the nodes at or above the threshold.

        Raises:
            TypeError: If ``score_threshold`` is not a number.
            ValueError: If it is NaN or infinite.
        """
        threshold = validate_score_threshold(score_threshold)
        if threshold is None:
            raise TypeError("score_threshold must be a number, got NoneType")
        return _filter_by_threshold(self.query(query, **kwargs), threshold)

    def hybrid_query(
        self,
        query_str: str,
        query_embedding: List[float],
        similarity_top_k: int = 10,
        vector_weight: float = 0.5,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Hybrid search combining vector similarity and BM25 text search.

        Uses Reciprocal Rank Fusion (RRF) to combine results.

        Args:
            query_str: Text query for BM25 search.
            query_embedding: Query embedding vector.
            similarity_top_k: Number of results to return.
            vector_weight: Weight for vector results (0.0-1.0). Defaults to 0.5.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query result with nodes and similarities.

        Raises:
            SecurityError: If parameters fail validation.
        """
        refuse_unknown_kwargs("hybrid_query", kwargs)
        return self._hybrid_search(
            query_str, query_embedding, similarity_top_k, vector_weight, None
        )

    def _hybrid_search(
        self,
        query_str: str,
        query_embedding: List[float],
        top_k: int,
        vector_weight: float,
        core_filter: Optional[dict],
    ) -> VectorStoreQueryResult:
        validate_text(query_str)
        validate_k(top_k)
        validate_weight(vector_weight, "vector_weight")

        collection = self._stored_collection(len(query_embedding))
        if collection is None:
            return _empty_result()

        results = collection.hybrid_search(
            vector=query_embedding,
            query=query_str,
            top_k=top_k,
            vector_weight=vector_weight,
            filter=core_filter,
        )

        # Core fuses the vector and BM25 ranks with RRF: higher is better
        # under every metric.
        return self._build_query_result(results, higher_is_better=True)

    def text_query(
        self,
        query_str: str,
        similarity_top_k: int = 10,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Full-text search using BM25 ranking.

        Args:
            query_str: Text query string.
            similarity_top_k: Number of results to return.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query result with nodes and similarities.

        Raises:
            SecurityError: If parameters fail validation.
        """
        refuse_unknown_kwargs("text_query", kwargs)
        return self._text_search(query_str, similarity_top_k, None)

    def _text_search(
        self, query_str: str, top_k: int, core_filter: Optional[dict]
    ) -> VectorStoreQueryResult:
        validate_text(query_str)
        validate_k(top_k)

        collection = self._open_existing_collection()
        if collection is None:
            return _empty_result()

        results = collection.text_search(query_str, top_k=top_k, filter=core_filter)

        # A BM25 relevance, not a metric score: higher is better.
        return self._build_query_result(results, higher_is_better=True)

    def contains_text_search(
        self,
        collection: str,
        column: str,
        keyword: str,
        k: int = 10,
    ) -> VectorStoreQueryResult:
        """Search for documents where a column contains a text substring.

        Builds and executes a VelesQL CONTAINS_TEXT query.

        Args:
            collection: The store's own collection name; any other is refused.
            column: Column name to search.
            keyword: Substring to match (case-sensitive).
            k: Maximum number of results. Defaults to 10.

        Returns:
            VectorStoreQueryResult with matching nodes.

        Raises:
            ValueError: If ``collection`` is not the store's collection.
            SecurityError: If ``k`` is not a count (``validate_k``: an
                integer from 1, never a bool or a float), or the built query
                fails validation.
        """
        k = validate_k(k)
        require_own_collection(
            "contains_text_search", validate_collection_name(collection), self.collection_name
        )
        stored = self._open_existing_collection()
        if stored is None:
            return _empty_result()

        keyword_escaped = keyword.replace("'", "''")
        # nosemgrep: python.lang.security.audit.formatted-sql-query.formatted-sql-query
        # Both names are validated (collection→[a-zA-Z0-9_-]+, column→[a-zA-Z0-9_.]+)
        # and rendered as quoted identifiers; keyword_escaped has its single
        # quotes doubled. Not a real SQL engine — VelesQL only.
        query_str = (
            f"SELECT * FROM {quote_identifier(self.collection_name)} "
            f"WHERE {quote_column(validate_column_name(column))} "
            f"CONTAINS_TEXT '{keyword_escaped}' "
            f"LIMIT {k}"
        )
        validate_query(query_str)

        results = stored.query(query_str)
        # No NEAR clause, so no metric score: core scores every match 1.0.
        return self._build_query_result(results, higher_is_better=True)

    def batch_query(
        self,
        queries: List[VectorStoreQuery],
        **kwargs: Any,
    ) -> List[VectorStoreQueryResult]:
        """Run several dense queries in one engine call.

        Each query keeps its own ``similarity_top_k``, ``filters`` and
        ``doc_ids``; ``node_ids`` restricts nothing, as in :meth:`query`. A
        batch runs dense queries: a query in another mode, or without an
        embedding, is refused.

        Raises:
            ValueError: For a query a batch cannot run.
            TypeError: For any keyword argument (none is read).
            SecurityError: If batch size exceeds limit.
        """
        refuse_unknown_kwargs("batch_query", kwargs)
        if not queries:
            return []

        # Security: Validate batch size
        validate_batch_size(len(queries))

        searches = [_dense_query_plan(query) for query in queries]
        collection = self._stored_collection(len(searches[0]["vector"]))
        if collection is None:
            return [_empty_result() for _ in queries]

        batch_results = collection.batch_search(searches)

        higher_is_better = self._metric_higher_is_better()
        return [
            self._build_query_result(res_list, higher_is_better=higher_is_better)
            for res_list in batch_results
        ]

    def multi_query_search(
        self,
        query_embeddings: List[List[float]],
        similarity_top_k: int = 10,
        fusion: str = "rrf",
        fusion_params: Optional[dict] = None,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Multi-query fusion search combining results from multiple query embeddings.

        Uses fusion strategies to combine results from multiple query reformulations,
        ideal for RAG pipelines using Multiple Query Generation (MQG).

        Args:
            query_embeddings: List of query embedding vectors.
            similarity_top_k: Number of results to return.
            fusion: Fusion strategy ("rrf", "weighted_rrf", "average",
                "maximum", "weighted", "relative_score"/"rsf").
            fusion_params: Parameters for fusion strategy:
                - RRF: {"k": 60} (default k=60)
                - WeightedRRF: {"weights": [0.7, 0.3]} — required, one per
                  query vector; "k" also applies
                - Weighted: {"avg_weight": 0.6, "max_weight": 0.3, "hit_weight": 0.1}
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query result with fused nodes and scores. RRF and relative-score
            scores are returned as core computes them (higher is better under
            every metric); average, maximum and weighted scores keep the
            metric's units, so on a distance metric they are mapped to a
            similarity like a plain query's.
        """
        refuse_unknown_kwargs("multi_query_search", kwargs)
        validate_k(similarity_top_k)
        if not query_embeddings:
            return _empty_result()

        fusion_strategy = self._build_fusion_strategy(fusion, fusion_params)
        collection = self._stored_collection(len(query_embeddings[0]))
        if collection is None:
            return _empty_result()

        results = collection.multi_query_search(
            vectors=query_embeddings,
            top_k=similarity_top_k,
            fusion=fusion_strategy,
        )

        higher_is_better = fused_higher_is_better(fusion_strategy, fusion, self.metric)
        return self._build_query_result(results, higher_is_better=higher_is_better)

    def _build_fusion_strategy(
        self,
        fusion: str,
        fusion_params: Optional[dict] = None,
    ) -> object:
        """Build a FusionStrategy from string name and params.

        Delegates to :func:`velesdb_common.fusion.build_fusion_strategy`
        to avoid duplication with the LangChain integration.
        """
        return _build_fusion_strategy_fn(fusion, fusion_params)

    def query_with_ef(
        self,
        query_embedding: List[float],
        ef_search: int,
        top_k: int = 10,
        **kwargs: Any,
    ) -> VectorStoreQueryResult:
        """Query with a custom HNSW ``ef_search`` parameter.

        Exposes the same capability as LangChain's
        ``similarity_search_with_ef``, allowing callers to trade recall for
        latency by controlling the HNSW search beam width at query time.

        Args:
            query_embedding: Dense query vector.
            ef_search: HNSW ``ef`` value for this query.  Larger values
                increase recall at the cost of higher latency.
            top_k: Number of results to return.  Defaults to 10.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            Query result with nodes and similarities.

        Raises:
            SecurityError: If ``top_k`` fails validation.
        """
        refuse_unknown_kwargs("query_with_ef", kwargs)
        validate_k(top_k)
        collection = self._stored_collection(len(query_embedding))
        if collection is None:
            return _empty_result()
        results = collection.search_with_ef(
            query_embedding, top_k=top_k, ef_search=ef_search,
        )
        return self._build_query_result(
            results, higher_is_better=self._metric_higher_is_better()
        )

    def query_ids(
        self,
        query_embedding: List[float],
        top_k: int = 10,
        **kwargs: Any,
    ) -> List[str]:
        """Query returning only node ids.

        The ids are the nodes' own — the ones :meth:`query` returns and
        :meth:`get_nodes` takes — not the engine's point ids. The store's
        ``search_quality`` applies, as in :meth:`query`.

        Args:
            query_embedding: Dense query vector.
            top_k: Number of IDs to return.  Defaults to 10.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of node ID strings, closest first.

        Raises:
            SecurityError: If ``top_k`` fails validation.
        """
        refuse_unknown_kwargs("query_ids", kwargs)
        validate_k(top_k)
        collection = self._stored_collection(len(query_embedding))
        if collection is None:
            return []
        quality = resolve_search_quality(None, getattr(self, "_search_quality", None), None)
        results, _fused = vector_search(
            collection, query_embedding, top_k, search_quality=quality
        )
        return [self._node_from_result(result).node_id for result in results]
