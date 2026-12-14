"""Search operation mixins for VelesDBVectorStore.

Contains vector/hybrid/text/sparse search methods extracted from
vectorstore.py to keep each file under the 500 NLOC limit (US-005).

Batch and multi-query search methods live in:
- :mod:`langchain_velesdb.multi_query_ops` — batch_search, multi_query_search
"""

from __future__ import annotations

import logging
from typing import Any, List, Optional, Tuple

from langchain_core.documents import Document
from langchain_core.runnables.config import run_in_executor
from velesdb_common.arguments import refuse_unknown_kwargs, validate_score_threshold
from velesdb_common.scores import metric_higher_is_better, to_similarity

from langchain_velesdb._common import (
    payload_to_doc_parts,
    _results_to_docs,
    _results_to_docs_with_score,
)
from langchain_velesdb.mmr import MMRSearchMixin
from langchain_velesdb.multi_query_ops import MultiQueryOpsMixin
from langchain_velesdb.security import (
    validate_k,
    validate_search_quality,
    validate_text,
    validate_weight,
    validate_sparse_vector,
    validate_query,
    validate_collection_name,
    validate_column_name,
)

from velesdb import SearchOptions as _SearchOptions
from velesdb import VelesDBError as _VelesDBError

logger = logging.getLogger(__name__)

# What the scored similarity searches read from ``**kwargs``. ``filter`` is
# there because it is how LangChain's retriever passes ``search_kwargs``.
_SEARCH_OPTIONS = ("filter", "sparse_vector", "sparse_index_name", "search_quality")


class SearchOpsMixin(MMRSearchMixin, MultiQueryOpsMixin):
    """Mixin providing all search and query operations for VelesDBVectorStore.

    Expects the host class to provide:
        - ``self._embedding``: Embeddings model
        - ``self._metric``: Distance metric name (e.g. ``"cosine"``)
        - ``self._open_existing_collection()``: The stored collection, or ``None``
        - ``self._to_document(result)``: Converts a result dict to a Document

    Batch and multi-query methods are inherited from
    :class:`~langchain_velesdb.multi_query_ops.MultiQueryOpsMixin`;
    by-vector and MMR search methods from
    :class:`~langchain_velesdb.mmr.MMRSearchMixin`.
    """

    def _run_vector_search(
        self,
        query_embedding: List[float],
        k: int,
        **options: Any,
    ) -> List[dict]:
        """Run the appropriate core vector search variant and return its results.

        Takes the keyword options of :meth:`_run_scored_vector_search`, which
        also says whether the scores are fused.
        """
        results, _fused = self._run_scored_vector_search(query_embedding, k, **options)
        return results

    def _run_scored_vector_search(
        self,
        query_embedding: List[float],
        k: int,
        *,
        filter: Optional[dict] = None,
        ef_search: Optional[int] = None,
        ids_only: bool = False,
        sparse_vector: Optional[dict] = None,
        sparse_index_name: Optional[str] = None,
        search_quality: Optional[str] = None,
    ) -> Tuple[List[dict], bool]:
        """Run the appropriate core vector search variant.

        Dispatch order: sparse → ids_only → quality → ef_search → filtered
        → plain.  ``filter`` combines with ``search_quality`` / ``ef_search``
        through the binding's ``search_with_quality_and_filter``; see
        :meth:`_run_dense_search` for the ef/filter sub-path.

        Args:
            query_embedding: Dense query vector.
            k: Number of results to return.
            filter: Optional metadata filter dict.
            ef_search: Optional custom HNSW ef_search parameter.
            ids_only: If True, return only IDs and scores.
            sparse_vector: Optional sparse vector dict for hybrid search.
            sparse_index_name: Optional name of the sparse index to query.
            search_quality: Optional quality preset string.

        Returns:
            The result dicts, and whether their scores are fused dense+sparse
            scores (higher-is-better under every metric) rather than the
            metric's own.
        """
        collection = self._open_existing_collection()
        if collection is None:
            return [], False

        if sparse_vector is not None:
            return self._run_sparse_search(
                collection, query_embedding, sparse_vector, k,
                filter=filter, sparse_index_name=sparse_index_name,
            )

        results = self._run_unfused_search(
            collection, query_embedding, k,
            filter=filter, ef_search=ef_search, ids_only=ids_only,
            search_quality=search_quality,
        )
        return results, False

    def _run_unfused_search(
        self,
        collection: Any,
        query_embedding: List[float],
        k: int,
        *,
        filter: Optional[dict],
        ef_search: Optional[int],
        ids_only: bool,
        search_quality: Optional[str],
    ) -> List[dict]:
        """The dense-only variants of :meth:`_run_scored_vector_search`."""
        if ids_only:
            return self._run_ids_search(collection, query_embedding, k, filter)

        if search_quality is not None and filter is not None:
            # The binding's filtered-quality leaf honours both, and resolves
            # ef_search over the preset exactly like the unfiltered dispatch
            # below (#2302).
            return collection.search_with_quality_and_filter(
                query_embedding, top_k=k, filter=filter,
                ef_search=ef_search, quality=search_quality,
            )

        if search_quality is not None and ef_search is None:
            return collection.search_with_quality(
                query_embedding, quality=search_quality, top_k=k,
            )

        # ef_search given alongside search_quality: the explicit ef_search wins
        # (same precedence as the core read gate); quality is not applied.
        return self._run_dense_search(collection, query_embedding, k,
                                      ef_search=ef_search, filter=filter)

    def _run_ids_search(
        self,
        collection: Any,
        query_embedding: List[float],
        k: int,
        filter: Optional[dict],
    ) -> List[dict]:
        """Return only {id, score} pairs (no payload fetch)."""
        if filter is not None:
            results = collection.search_with_filter(
                query_embedding, top_k=k, filter=filter,
            )
            return [{"id": r["id"], "score": r["score"]} for r in results]
        return collection.search_ids(query_embedding, top_k=k)

    def _run_dense_search(
        self,
        collection: Any,
        query_embedding: List[float],
        k: int,
        *,
        ef_search: Optional[int] = None,
        filter: Optional[dict] = None,
    ) -> List[dict]:
        """Run plain dense search, optionally with ef_search and/or filter.

        ``ef_search`` combined with ``filter`` routes through the binding's
        ``search_with_quality_and_filter`` (#2302).
        """
        if ef_search is not None:
            if filter is not None:
                return collection.search_with_quality_and_filter(
                    query_embedding, top_k=k, filter=filter, ef_search=ef_search,
                )
            return collection.search_with_ef(query_embedding, top_k=k, ef_search=ef_search)
        if filter is not None:
            return collection.search_with_filter(query_embedding, top_k=k, filter=filter)
        return collection.search_request(_SearchOptions(vector=query_embedding, k=k))

    def _run_sparse_search(
        self,
        collection: Any,
        query_embedding: List[float],
        sparse_vector: dict,
        k: int,
        *,
        filter: Optional[dict] = None,
        sparse_index_name: Optional[str] = None,
    ) -> Tuple[List[dict], bool]:
        """Run hybrid dense+sparse search, degrading to dense-only on failure.

        The PyO3 ``search()`` method accepts ``sparse_vector`` and
        ``sparse_index_name`` as keyword arguments for hybrid RRF fusion.

        Args:
            collection: VelesDB collection object.
            query_embedding: Dense query vector.
            sparse_vector: Sparse vector dict mapping int term IDs to float weights.
            k: Number of results to return.
            filter: Optional metadata filter dict.
            sparse_index_name: Optional named sparse index to query (e.g. for
                BGE-M3 multi-model embeddings). ``None`` uses the default index.

        Returns:
            The search result dicts, and whether they are fused: ``True`` for
            the hybrid results, ``False`` for the dense-only fallback, whose
            scores are the metric's own.
        """
        search_kwargs: dict[str, Any] = {
            "vector": query_embedding,
            "sparse_vector": sparse_vector,
            "k": k,
        }
        if sparse_index_name is not None:
            search_kwargs["sparse_index_name"] = sparse_index_name
        if filter is not None:
            search_kwargs["filter"] = filter

        try:
            # A sparse branch is higher-is-better, so the fused scores never
            # stay in a distance metric's units (core's
            # FusionStrategy::fused_direction over mixed branches).
            return collection.search_request(_SearchOptions(**search_kwargs)), True
        except (RuntimeError, TypeError, ValueError, _VelesDBError) as exc:
            # Since Wave 3 Commit 2, `VELES-015 SearchNotSupported` is
            # routed to `ValueError`, and other sparse-search failures
            # from the Rust layer surface as `VelesDBError` subclasses
            # rather than flat `RuntimeError`. Catching all three keeps
            # the dense-only fallback path intact.
            logger.warning(
                "Hybrid sparse search failed (%s); falling back to dense-only search. "
                "Ensure the collection was indexed with sparse vectors to enable hybrid search.",
                exc,
            )
            if filter is not None:
                results = collection.search_with_filter(query_embedding, top_k=k, filter=filter)
            else:
                results = collection.search_request(_SearchOptions(vector=query_embedding, k=k))
            return results, False

    def similarity_search(
        self,
        query: str,
        k: int = 4,
        **kwargs: Any,
    ) -> List[Document]:
        """Search for documents similar to the query.

        Args:
            query: Query string to search for.
            k: Number of results to return. Defaults to 4.
            **kwargs: ``filter`` (a VelesDB filter dict), ``sparse_vector``,
                ``sparse_index_name`` and ``search_quality``, as for
                :meth:`similarity_search_with_score`.

        Returns:
            List of Documents most similar to the query.

        Raises:
            SecurityError: If parameters fail validation.
            TypeError: For any other keyword argument.
        """
        results, _fused = self._scored_search_with_score("similarity_search", query, k, kwargs)
        return [doc for doc, _ in results]

    def similarity_search_with_score(
        self,
        query: str,
        k: int = 4,
        **kwargs: Any,
    ) -> List[Tuple[Document, float]]:
        """Search for documents with similarity scores.

        Pass ``sparse_vector={0: 1.5, 3: 0.8}`` in *kwargs* to perform
        hybrid dense+sparse search (auto RRF k=60).

        Pass ``sparse_index_name="bge-m3-sparse"`` in *kwargs* to target a
        specific named sparse index instead of the default one.

        Pass ``search_quality="accurate"`` (or any valid preset) to override
        the instance-level quality for this call only.

        Args:
            query: Query string to search for.
            k: Number of results to return. Defaults to 4.
            **kwargs: Accepts ``filter`` (a VelesDB filter dict),
                ``sparse_vector``, ``sparse_index_name`` and
                ``search_quality``; any other keyword is a ``TypeError``.

        Returns:
            List of (Document, score) tuples. For the cosine metric, dense
            scores are normalised from ``[-1, 1]`` to ``[0, 1]`` (higher is
            more similar); a hybrid search that fell back to dense-only is
            normalised too. Under ``euclidean`` and ``hamming`` the score is
            the raw distance (lower is closer); use
            :meth:`similarity_search_with_relevance_scores` for scores that
            are higher-is-closer under every metric. Hybrid dense+sparse
            results keep their raw fused scores.
        """
        docs_with_scores, _fused = self._scored_search_with_score(
            "similarity_search_with_score", query, k, kwargs
        )
        return docs_with_scores

    def _scored_search_with_score(
        self,
        method: str,
        query: str,
        k: int,
        kwargs: dict,
    ) -> Tuple[List[Tuple[Document, float]], bool]:
        """:meth:`similarity_search_with_score`'s results, and whether they are fused.

        ``method`` is the public method the caller used and ``kwargs`` what
        it received: an option none of them reads is refused under its name.
        """
        refuse_unknown_kwargs(method, kwargs, _SEARCH_OPTIONS)
        validate_text(query)
        validate_k(k)
        sparse_vector = kwargs.get("sparse_vector")
        if sparse_vector is not None:
            validate_sparse_vector(sparse_vector)
        sparse_index_name = kwargs.get("sparse_index_name")
        quality = kwargs.get("search_quality", getattr(self, "_search_quality", None))
        if quality is not None:
            quality = validate_search_quality(quality)
        query_embedding = self._embedding.embed_query(query)
        results, fused = self._run_scored_vector_search(
            query_embedding, k,
            sparse_vector=sparse_vector,
            sparse_index_name=sparse_index_name,
            search_quality=quality,
            filter=kwargs.get("filter"),
        )
        docs_with_scores = _results_to_docs_with_score(results)
        # Cosine similarity is in [-1, 1]; normalise to [0, 1] so scores are
        # directly usable as relevance scores. Fused hybrid results carry
        # RRF scores, which are not cosine values — leave them as-is.
        if self._metric == "cosine" and not fused:
            docs_with_scores = [
                (doc, (score + 1.0) / 2.0) for doc, score in docs_with_scores
            ]
        return docs_with_scores, fused

    def similarity_search_with_relevance_scores(
        self,
        query: str,
        k: int = 4,
        score_threshold: Optional[float] = None,
        **kwargs: Any,
    ) -> List[Tuple[Document, float]]:
        """Search for documents with relevance scores and optional threshold.

        Relevance scores are higher-is-closer under every metric: cosine
        scores as :meth:`similarity_search_with_score` normalises them, dot
        and Jaccard similarities unchanged, a ``euclidean`` or ``hamming``
        distance ``d`` mapped to ``1 / (1 + d)`` (the metric's direction
        comes from velesdb-core through :mod:`velesdb_common.scores`), and
        fused hybrid scores unchanged.

        Args:
            query: Query string to search for.
            k: Number of results to return. Defaults to 4.
            score_threshold: Minimum relevance score. Only documents with
                relevance >= threshold are returned, so a threshold keeps the
                closest documents under every metric (under a distance
                metric, ``t`` keeps those within distance ``1 / t - 1``).
            **kwargs: Additional arguments, as for
                :meth:`similarity_search_with_score`.

        Returns:
            List of (Document, relevance) tuples above threshold.
        """
        score_threshold = validate_score_threshold(score_threshold)
        docs_with_scores, fused = self._scored_search_with_score(
            "similarity_search_with_relevance_scores", query, k, kwargs
        )
        higher_is_better = fused or metric_higher_is_better(self._metric)
        results = [
            (doc, to_similarity(score, higher_is_better)) for doc, score in docs_with_scores
        ]
        if score_threshold is not None:
            results = [(doc, score) for doc, score in results if score >= score_threshold]
        return results

    async def asimilarity_search_with_relevance_scores(
        self,
        query: str,
        k: int = 4,
        **kwargs: Any,
    ) -> List[Tuple[Document, float]]:
        """Async :meth:`similarity_search_with_relevance_scores`.

        LangChain's default async path maps raw scores through
        ``_select_relevance_score_fn``, which knows neither the metric's
        direction nor whether a result is fused; the async retriever with
        ``search_type="similarity_score_threshold"`` reaches it too. Running
        the sync method keeps one relevance rule for both.
        """
        return await run_in_executor(
            None, self.similarity_search_with_relevance_scores, query, k, **kwargs
        )

    def similarity_search_with_filter(
        self,
        query: str,
        k: int = 4,
        metadata_filter: Optional[dict] = None,
        *,
        filter: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Document]:
        """Search for documents with metadata filtering.

        Args:
            query: Query string to search for.
            k: Number of results to return. Defaults to 4.
            metadata_filter: Metadata filter dict (VelesDB filter format).
            filter: Alias for metadata_filter (backward compatibility).
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of Documents matching the query and filter.
        """
        refuse_unknown_kwargs("similarity_search_with_filter", kwargs)
        effective_filter = metadata_filter or filter
        query_embedding = self._embedding.embed_query(query)
        results = self._run_vector_search(query_embedding, k, filter=effective_filter)
        return _results_to_docs(results)

    def similarity_search_with_ef(
        self,
        query: str,
        k: int = 4,
        ef_search: int = 64,
        filter: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Document]:
        """Search using the core HNSW ef_search tuning parameter.

        Args:
            query: Query string to search for.
            k: Number of results to return. Defaults to 4.
            ef_search: HNSW ``ef_search`` override. Defaults to 64.
            filter: Optional metadata filter dict; combined with
                ``ef_search`` through the binding's
                ``search_with_quality_and_filter`` (#2302).
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of Documents.
        """
        refuse_unknown_kwargs("similarity_search_with_ef", kwargs)
        validate_text(query)
        validate_k(k)
        query_embedding = self._embedding.embed_query(query)
        results = self._run_vector_search(
            query_embedding, k, ef_search=ef_search, filter=filter,
        )
        return _results_to_docs(results)

    def similarity_search_ids(
        self,
        query: str,
        k: int = 4,
        filter: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[dict]:
        """Search returning only {id, score} for parity with velesdb-core."""
        refuse_unknown_kwargs("similarity_search_ids", kwargs)
        validate_text(query)
        validate_k(k)
        query_embedding = self._embedding.embed_query(query)
        return self._run_vector_search(query_embedding, k, filter=filter, ids_only=True)

    def hybrid_search(
        self,
        query: str,
        k: int = 4,
        vector_weight: float = 0.5,
        filter: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Tuple[Document, float]]:
        """Hybrid search combining vector similarity and BM25 text search.

        Uses Reciprocal Rank Fusion (RRF) to combine results.

        Args:
            query: Query string for both vector and text search.
            k: Number of results to return. Defaults to 4.
            vector_weight: Weight for vector results (0.0-1.0). Defaults to 0.5.
            filter: Optional metadata filter dict.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of (Document, score) tuples.

        Raises:
            SecurityError: If parameters fail validation.
        """
        refuse_unknown_kwargs("hybrid_search", kwargs)
        validate_text(query)
        validate_k(k)
        validate_weight(vector_weight, "vector_weight")

        collection = self._open_existing_collection()
        if collection is None:
            return []
        query_embedding = self._embedding.embed_query(query)

        search_kwargs: dict[str, Any] = {
            "vector": query_embedding,
            "query": query,
            "top_k": k,
            "vector_weight": vector_weight,
        }
        if filter:
            search_kwargs["filter"] = filter

        results = collection.hybrid_search(**search_kwargs)
        return _results_to_docs_with_score(results)

    def text_search(
        self,
        query: str,
        k: int = 4,
        filter: Optional[dict] = None,
        **kwargs: Any,
    ) -> List[Tuple[Document, float]]:
        """Full-text search using BM25 ranking.

        Args:
            query: Text query string.
            k: Number of results to return. Defaults to 4.
            filter: Optional metadata filter dict.
            **kwargs: None is read; any keyword is a ``TypeError``.

        Returns:
            List of (Document, score) tuples.

        Raises:
            SecurityError: If parameters fail validation.
        """
        refuse_unknown_kwargs("text_search", kwargs)
        validate_text(query)
        validate_k(k)

        collection = self._open_existing_collection()
        if collection is None:
            raise ValueError("Collection not initialized. Add documents first.")

        if filter:
            results = collection.text_search(query, top_k=k, filter=filter)
        else:
            results = collection.text_search(query, top_k=k)

        return _results_to_docs_with_score(results)

    def contains_text_search(
        self,
        collection: str,
        column: str,
        keyword: str,
        k: int = 10,
    ) -> List[Document]:
        """Search for documents where a column contains a text substring.

        Builds and executes a VelesQL CONTAINS_TEXT query.

        Args:
            collection: Collection name for the FROM clause.
            column: Column name to search.
            keyword: Substring to match (case-sensitive).
            k: Maximum number of results. Defaults to 10.

        Returns:
            List of LangChain Documents matching the query.

        Raises:
            ValueError: If collection is not initialized or k < 1.
            SecurityError: If the built query fails validation.
        """
        if k < 1:
            raise ValueError("k must be a positive integer")
        stored = self._open_existing_collection()
        if stored is None:
            raise ValueError("Collection not initialized. Add documents first.")

        collection = validate_collection_name(collection)
        column = validate_column_name(column)
        keyword_escaped = keyword.replace("'", "''")
        # nosemgrep: python.lang.security.audit.formatted-sql-query.formatted-sql-query
        # All identifiers validated: collection→[a-zA-Z0-9_-]+, column→[a-zA-Z0-9_.]+,
        # keyword_escaped has single-quotes doubled. Not a real SQL engine — VelesQL only.
        query_str = (
            f"SELECT * FROM {collection} "
            f"WHERE {column} CONTAINS_TEXT '{keyword_escaped}' "
            f"LIMIT {k}"
        )
        validate_query(query_str)

        results = stored.query(query_str)
        documents: List[Document] = []
        for result in results:
            text, metadata = payload_to_doc_parts(result)
            documents.append(Document(page_content=text, metadata=metadata))
        return documents
