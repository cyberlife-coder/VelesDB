"""VelesDB Graph Retriever for LangChain.

Provides a retriever that combines vector search with graph traversal
for context expansion in RAG applications.

Example:
    >>> from langchain_velesdb import VelesDBVectorStore, GraphRetriever
    >>>
    >>> # Native mode (no server required)
    >>> vector_store = VelesDBVectorStore(path="./db", collection="docs")
    >>> retriever = GraphRetriever(
    ...     vector_store=vector_store,
    ...     mode="native",
    ...     graph_collection_name="my_graph",
    ...     max_depth=2,
    ...     expand_k=5
    ... )
    >>>
    >>> # REST mode (backward-compatible)
    >>> retriever = GraphRetriever(
    ...     vector_store=vector_store,
    ...     mode="rest",
    ...     server_url="http://localhost:8080",
    ...     max_depth=2,
    ...     expand_k=5
    ... )
    >>>
    >>> docs = retriever.invoke("What is machine learning?")
"""

from typing import Any, List, Optional, Tuple
import hashlib
import logging

from velesdb_common.graph import (
    is_timeout_exception,
    open_native_graph,
    traversal_strategy,
    traverse_graph_rest,
)

logger = logging.getLogger(__name__)

try:
    from langchain_core.retrievers import BaseRetriever
    from langchain_core.documents import Document
    from langchain_core.callbacks import CallbackManagerForRetrieverRun
except ImportError:
    # Fallback for older langchain versions
    from langchain.schema.retriever import BaseRetriever
    from langchain.schema.document import Document
    from langchain.callbacks.manager import CallbackManagerForRetrieverRun


def _infer_db_path(vector_store: Any) -> Optional[str]:
    """Try to infer the database path from a vector store instance."""
    for attr in ("_db_path", "_path", "_data_path"):
        path = getattr(vector_store, attr, None)
        if path is not None:
            return str(path)
    return None


class GraphRetriever(BaseRetriever):
    """Retriever that uses graph traversal for context expansion.

    This retriever implements the "seed + expand" pattern:
    1. Vector search to find initial seed documents
    2. Graph traversal to expand context to related documents
    3. Return combined results for RAG

    Results: the ``seed_k`` vector hits first, best score first, then the
    documents the graph reaches from them — seed by seed, each in traversal
    order — skipping any already returned or that the vector store cannot
    return, until ``expand_k`` documents in all. Seeds carry
    ``graph_depth=0``; a neighbour carries ``graph_depth`` = its hops from the
    nearest seed, as the traversal reports it, and no ``relevance_score``: it
    was reached through the graph, not scored. With ``low_latency=True`` only
    the seeds are returned.

    Failures are not results: a traversal the engine or the server fails
    raises, and so does a neighbour the vector store fails to return. Only a
    neighbour that is not in the vector store is skipped. The one declared
    exception is a traversal *timeout* with ``fallback_on_timeout=True`` (the
    default): the seeds come back labelled ``retrieval_mode="vector_fallback"``.

    ``expansion_strategy`` is ``"breadth_first"`` (default) or
    ``"depth_first"``: the traversal the engine runs from each seed.

    Supports two modes:

    - ``"native"`` (default): uses the VelesDB Python bindings directly,
      no server required. Requires either ``db_path`` or a vector store with
      a ``_db_path`` / ``_path`` attribute, plus ``graph_collection_name``.
    - ``"rest"``: legacy HTTP mode — calls the VelesDB REST server.
      Requires ``server_url``.

    Args:
        vector_store: VelesDBVectorStore instance.
        mode: Operation mode, either ``"native"`` or ``"rest"`` (default: ``"native"``).
        db_path: Filesystem path to VelesDB data directory (native mode).
            If omitted, inferred from ``vector_store._db_path`` / ``_path``.
        graph_collection_name: Name of the graph collection (native mode).
        server_url: URL of VelesDB server (REST mode only).
        seed_k: Number of vector search hits the graph is expanded from
            (default: 3).
        expand_k: Maximum documents returned, seeds included (default: 10).
        max_depth: Maximum graph traversal depth (default: 2).
        rel_types: Relationship types to follow (default: all).
        score_threshold: Minimum relevance score for seed documents
            (default: 0.0), compared to the vector store's
            ``similarity_search_with_relevance_scores``, which is
            higher-is-closer under every metric. The seeds'
            ``relevance_score`` metadata carries the same value.
        low_latency: If True, skip graph expansion for minimal latency (default: False).
        timeout_ms: Timeout for REST graph operations in milliseconds (default: 1000).
        fallback_on_timeout: If True, return vector-only results on timeout (default: True).

    Example:
        >>> # Native mode — preferred
        >>> retriever = GraphRetriever(
        ...     vector_store=vector_store,
        ...     mode="native",
        ...     graph_collection_name="my_graph",
        ...     seed_k=3,
        ...     expand_k=10,
        ...     max_depth=2
        ... )
        >>>
        >>> # REST mode — backward-compatible
        >>> retriever = GraphRetriever(
        ...     vector_store=vector_store,
        ...     mode="rest",
        ...     server_url="http://localhost:8080",
        ...     seed_k=3,
        ...     expand_k=10,
        ...     max_depth=2
        ... )
        >>>
        >>> # Minimal latency mode (vector search only)
        >>> fast_retriever = GraphRetriever(
        ...     vector_store=vector_store,
        ...     low_latency=True
        ... )
    """

    vector_store: Any  # VelesDBVectorStore
    mode: str = "native"
    db_path: Optional[str] = None
    graph_collection_name: Optional[str] = None
    server_url: str = "http://localhost:8080"
    seed_k: int = 3
    expand_k: int = 10
    max_depth: int = 2
    rel_types: Optional[List[str]] = None
    score_threshold: float = 0.0
    low_latency: bool = False
    timeout_ms: int = 1000
    fallback_on_timeout: bool = True
    expansion_strategy: str = "breadth_first"  # or "depth_first"

    class Config:
        arbitrary_types_allowed = True

    def __init__(self, **kwargs: Any) -> None:
        super().__init__(**kwargs)

        # Store native graph collection as a plain instance attribute so it
        # stays outside Pydantic's field system (works for both v1 and v2).
        object.__setattr__(self, "_graph_collection", None)
        traversal_strategy(self.expansion_strategy)

        if self.mode == "rest":
            from langchain_velesdb.security import validate_url, validate_k
            validate_url(self.server_url)
            validate_k(self.seed_k, "seed_k")
            validate_k(self.expand_k, "expand_k")
        elif self.mode == "native":
            from langchain_velesdb.security import validate_k
            validate_k(self.seed_k, "seed_k")
            validate_k(self.expand_k, "expand_k")
            # low_latency mode never traverses the graph, so it must not
            # require a graph collection to exist (vector-only retrieval).
            if not self.low_latency:
                object.__setattr__(self, "_graph_collection", self._init_native_graph())
        else:
            raise ValueError(
                f"Invalid mode '{self.mode}'. Must be 'native' or 'rest'."
            )

    def _init_native_graph(self) -> Any:
        """Resolve the shared Database and open the native graph collection.

        Reuses the vector store's lazy Database instance (via ``_get_db()``)
        instead of opening a second ``velesdb.Database`` on the same path,
        which would trigger VELES-031 (exclusive write-lock error).

        If the vector store does not expose ``_get_db``, falls back to the
        shared ``open_native_graph`` helper which opens its own Database.
        In that case the caller must ensure the vector store's Database is
        not already open on the same path.
        """
        if not self.graph_collection_name:
            raise ValueError(
                "Native mode requires 'graph_collection_name'."
            )
        get_db = getattr(self.vector_store, "_get_db", None)
        if get_db is not None:
            return self._open_graph_from_shared_db(get_db)
        return self._open_graph_from_path()

    def _open_graph_from_shared_db(self, get_db: Any) -> Any:
        """Open graph collection from the vector store's shared Database."""
        db = get_db()
        graph = db.get_graph_collection(self.graph_collection_name)
        if graph is None:
            raise ValueError(
                f"Graph collection '{self.graph_collection_name}' not found "
                "in the shared database."
            )
        return graph

    def _open_graph_from_path(self) -> Any:
        """Open graph collection by resolving db_path (fallback path).

        Reuses the vector store's ``_config`` (``velesdb.VelesConfigOptions``)
        when present — the same source ``_get_db()`` uses — so the graph
        database is opened with the same engine configuration.
        """
        resolved_path = self.db_path or _infer_db_path(self.vector_store)
        if resolved_path is None:
            raise ValueError(
                "Native mode requires 'db_path' or a vector store with a "
                "'_db_path' / '_path' attribute."
            )
        config = getattr(self.vector_store, "_config", None)
        if config is None:
            # Keep the pre-config call shape so a velesdb-common that
            # predates open_native_graph's ``config`` parameter (floor
            # 3.8.0) stays compatible when the feature is unused.
            return open_native_graph(resolved_path, self.graph_collection_name)
        return open_native_graph(
            resolved_path, self.graph_collection_name, config=config
        )

    def _get_relevant_documents(
        self,
        query: str,
        *,
        run_manager: Optional[CallbackManagerForRetrieverRun] = None,
    ) -> List[Document]:
        """Get relevant documents using vector search + graph expansion.

        Args:
            query: The query string.
            run_manager: Callback manager (optional).

        Returns:
            List of relevant documents.
        """
        # Relevance scores are higher-is-closer under every metric, so the
        # threshold keeps the closest seeds under euclidean/hamming too.
        seeds = self.vector_store.similarity_search_with_relevance_scores(
            query,
            k=self.seed_k,
            score_threshold=self.score_threshold,
        )

        if not seeds:
            return []

        if self.low_latency:
            return self._build_vector_only_results(seeds)

        return self._build_expanded_results(seeds)

    def _build_vector_only_results(
        self, seeds: List[Any]
    ) -> List[Document]:
        """Return seed documents annotated for vector-only mode."""
        result_docs = []
        for doc, score in seeds[: self.expand_k]:
            doc.metadata["graph_depth"] = 0
            doc.metadata["relevance_score"] = score
            doc.metadata["retrieval_mode"] = "vector_only"
            result_docs.append(doc)
        return result_docs

    def _build_expanded_results(self, seeds: List[Any]) -> List[Document]:
        """Run graph expansion and return combined document list.

        ID convention (langchain): seed IDs are the **internal VelesDB
        point IDs** injected by ``payload_to_doc_parts`` as
        ``metadata["_int_id"]``. Graph edges must therefore be inserted
        with ``source`` / ``target`` matching those internal IDs, which
        are ``velesdb_common.ids.point_id`` of the document ids — the point
        the llamaindex integration derives for the same id.

        ``seed_docs`` and ``neighbour_ids`` are dicts used as insertion-ordered
        sets: seeds keep their vector-search order, and neighbours the order
        they were reached in (seed by seed, each seed's traversal in order).
        """
        neighbour_ids: dict = {}
        seed_docs: dict = {}
        graph_available = True

        for doc, score in seeds:
            doc_id = doc.metadata.get("_int_id")
            if doc_id is None:
                continue
            seed_docs[doc_id] = (doc, score)

            if graph_available:
                graph_available = self._expand_from_seed(
                    doc_id, neighbour_ids, graph_available
                )

        return self._assemble_results(seed_docs, neighbour_ids, graph_available)

    def _expand_from_seed(
        self, doc_id: int, neighbour_ids: dict, graph_available: bool
    ) -> bool:
        """Traverse graph from one seed node; return updated graph_available flag.

        Reached ids are added to ``neighbour_ids`` (id -> depth) in traversal
        order. An id already there keeps its first position and the smaller
        depth, so a neighbour's depth counts hops from the nearest seed.

        A timeout with ``fallback_on_timeout`` returns ``False`` — the caller
        answers with the seeds, labelled as a fallback. Every other failure
        propagates: it is not a seed without neighbours.
        """
        try:
            reached = self._traverse_graph(doc_id)
        except Exception as exc:
            if self.fallback_on_timeout and self._is_timeout(exc):
                logger.warning(
                    "Graph traversal timeout for node %s, falling back to vector-only",
                    doc_id,
                )
                return False
            raise
        for neighbor_id, depth in reached:
            neighbour_ids[neighbor_id] = min(depth, neighbour_ids.get(neighbor_id, depth))
        return graph_available

    def _is_timeout(self, exc: Exception) -> bool:
        """Return True if the exception represents a network/operation timeout."""
        return is_timeout_exception(exc)

    def _assemble_results(
        self,
        seed_docs: dict,
        neighbour_ids: dict,
        graph_available: bool,
    ) -> List[Document]:
        """Seeds in vector-search order, then neighbours, at most ``expand_k``."""
        retrieval_mode = "graph_expanded" if graph_available else "vector_fallback"
        result_docs: List[Document] = []

        for _doc_id, (doc, score) in seed_docs.items():
            doc.metadata["graph_depth"] = 0
            doc.metadata["relevance_score"] = score
            doc.metadata["retrieval_mode"] = retrieval_mode
            result_docs.append(doc)

        result_docs = result_docs[: self.expand_k]
        if graph_available:
            self._append_neighbor_docs(result_docs, neighbour_ids, seed_docs)
        return result_docs

    def _append_neighbor_docs(
        self, result_docs: List[Document], neighbour_ids: dict, seed_docs: dict
    ) -> None:
        """Append neighbours in reach order until ``expand_k`` documents.

        A neighbour that is a seed is skipped, and so is one that is not in
        the vector store; neither takes a slot. A neighbour the store fails
        to return raises. Neighbours carry no ``relevance_score``: they were
        reached through the graph, not scored.
        """
        for neighbor_id, depth in neighbour_ids.items():
            if len(result_docs) >= self.expand_k:
                return
            if neighbor_id in seed_docs:
                continue
            neighbor_doc = self._fetch_document(neighbor_id)
            if neighbor_doc is not None:
                neighbor_doc.metadata["graph_depth"] = depth
                neighbor_doc.metadata["retrieval_mode"] = "graph_expanded"
                result_docs.append(neighbor_doc)

    def _traverse_graph(self, source_id: int) -> List[Tuple[int, int]]:
        """Traverse graph from source node, dispatching to native or REST.

        Args:
            source_id: Starting node ID.

        Returns:
            ``(node_id, depth)`` pairs in traversal order, ``depth`` being
            the number of hops from ``source_id``.
        """
        if self.mode == "native":
            return self._traverse_graph_native(source_id)
        return self._traverse_graph_rest(source_id)

    def _traverse_graph_native(self, source_id: int) -> List[Tuple[int, int]]:
        """Traverse graph using the native Python bindings.

        Args:
            source_id: Starting node ID.

        Returns:
            ``(node_id, depth)`` pairs in traversal order.
        """
        graph = self._graph_collection
        depth_first = traversal_strategy(self.expansion_strategy) == "dfs"
        traverse = graph.traverse_dfs if depth_first else graph.traverse_bfs
        results = traverse(
            source_id,
            max_depth=self.max_depth,
            limit=self.expand_k * 2,
            rel_types=self.rel_types or [],
        )
        return [(r["target_id"], r["depth"]) for r in results]

    def _traverse_graph_rest(self, source_id: int) -> List[Tuple[int, int]]:
        """Traverse graph via the VelesDB REST API.

        Args:
            source_id: Starting node ID.

        Returns:
            ``(node_id, depth)`` pairs in traversal order.

        Raises:
            requests.exceptions.Timeout: If the request exceeds ``timeout_ms``.
            RuntimeError: If the server answers anything but 200.
            ImportError: If ``requests`` is not installed
                (``pip install 'velesdb-common[rest]'``).
        """
        return traverse_graph_rest(
            self.server_url,
            self.vector_store.collection_name,
            source_id,
            max_depth=self.max_depth,
            expand_k=self.expand_k,
            rel_types=self.rel_types,
            timeout_ms=self.timeout_ms,
            strategy=traversal_strategy(self.expansion_strategy),
        )

    def _fetch_document(self, doc_id: int) -> Optional[Document]:
        """Fetch a document by ID from the vector store.

        Args:
            doc_id: Document ID.

        Returns:
            Document, or None if the vector store holds no such point.
        """
        results = self.vector_store.get_by_ids([doc_id])
        return results[0] if results else None


class GraphQARetriever(GraphRetriever):
    """Graph-enhanced retriever optimized for Q&A tasks.

    Extends GraphRetriever with:
    - Automatic re-ranking based on graph distance
    - Deduplication of similar documents

    Example:
        >>> retriever = GraphQARetriever(
        ...     vector_store=vector_store,
        ...     mode="native",
        ...     graph_collection_name="my_graph",
        ...     expansion_strategy="breadth_first"
        ... )
    """

    deduplicate: bool = True

    def _get_relevant_documents(
        self,
        query: str,
        *,
        run_manager: Optional[CallbackManagerForRetrieverRun] = None,
    ) -> List[Document]:
        """Get relevant documents with re-ranking."""
        docs = super()._get_relevant_documents(query, run_manager=run_manager)

        if self.deduplicate:
            docs = self._deduplicate(docs)

        # Re-rank: seeds first, then by graph depth
        docs.sort(key=lambda d: (
            d.metadata.get("graph_depth", 999),
            -d.metadata.get("relevance_score", 0)
        ))

        return docs

    def _deduplicate(self, docs: List[Document]) -> List[Document]:
        """Remove duplicate documents based on stable content hash."""
        seen = set()
        unique = []
        for doc in docs:
            # Use SHA256 for deterministic, collision-resistant hashing
            content_hash = hashlib.sha256(
                doc.page_content[:200].encode("utf-8")
            ).hexdigest()
            if content_hash not in seen:
                seen.add(content_hash)
                unique.append(doc)
        return unique
