"""Haystack retriever component backed by a :class:`VelesDBDocumentStore`."""

from typing import Any, Dict, List, Optional

from haystack import component, default_from_dict, default_to_dict
from haystack.dataclasses import Document, SparseEmbedding

from haystack_velesdb.document_store import VelesDBDocumentStore
from velesdb_common.arguments import require_count


@component
class VelesDBEmbeddingRetriever:
    """Retrieves documents from a :class:`VelesDBDocumentStore` by dense
    embedding similarity, for use inside a Haystack ``Pipeline``.

    Ships the component the ecosystem expects (like ``QdrantEmbeddingRetriever``)
    so callers no longer have to hand-roll a ``@component`` wrapper: connect an
    embedder's ``embedding`` output to this component's ``query_embedding`` input.
    ``top_k`` / ``filters`` set at construction can be overridden per ``run``.
    ``return_embedding`` (off by default, as in Haystack's own retrievers)
    returns each document with its ``embedding``.
    """

    def __init__(
        self,
        document_store: VelesDBDocumentStore,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        scale_score: bool = True,
        return_embedding: bool = False,
    ) -> None:
        self._document_store = document_store
        self._top_k = require_count("top_k", top_k, minimum=0)
        self._filters = filters
        self._scale_score = scale_score
        self._return_embedding = return_embedding

    @component.output_types(documents=List[Document])
    def run(
        self,
        query_embedding: List[float],
        top_k: Optional[int] = None,
        filters: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, List[Document]]:
        """Run dense retrieval for ``query_embedding``."""
        documents = self._document_store.embedding_retrieval(
            query_embedding,
            top_k=self._top_k if top_k is None else top_k,
            filters=self._filters if filters is None else filters,
            scale_score=self._scale_score,
            return_embedding=self._return_embedding,
        )
        return {"documents": documents}

    def to_dict(self) -> Dict[str, Any]:
        """Serialize the component (and its store) for pipeline persistence."""
        return default_to_dict(
            self,
            document_store=self._document_store.to_dict(),
            top_k=self._top_k,
            filters=self._filters,
            scale_score=self._scale_score,
            return_embedding=self._return_embedding,
        )

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "VelesDBEmbeddingRetriever":
        """Rebuild the component (and its store) from a serialized pipeline."""
        return _store_from_dict(cls, data)


def _store_from_dict(cls: Any, data: Dict[str, Any]) -> Any:
    """Rebuild a retriever of *cls* whose ``document_store`` is serialized."""
    store_data = data["init_parameters"]["document_store"]
    data["init_parameters"]["document_store"] = VelesDBDocumentStore.from_dict(store_data)
    return default_from_dict(cls, data)


@component
class VelesDBSparseEmbeddingRetriever:
    """Retrieves documents from a :class:`VelesDBDocumentStore` by sparse
    embedding, for use inside a Haystack ``Pipeline``.

    Connect a sparse embedder's ``sparse_embedding`` output to
    ``query_sparse_embedding``. It reads the sparse index a document's
    ``sparse_embedding`` is written to (or the named *sparse_index_name*);
    see :meth:`VelesDBDocumentStore.sparse_embedding_retrieval`. ``top_k``,
    ``filters``, ``scale_score`` and ``return_embedding`` set at
    construction can be overridden per ``run``.
    """

    def __init__(  # pylint: disable=too-many-arguments,too-many-positional-arguments
        self,
        document_store: VelesDBDocumentStore,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        scale_score: bool = False,
        return_embedding: bool = False,
        sparse_index_name: Optional[str] = None,
    ) -> None:
        self._document_store = document_store
        self._top_k = require_count("top_k", top_k, minimum=0)
        self._filters = filters
        self._scale_score = scale_score
        self._return_embedding = return_embedding
        self._sparse_index_name = sparse_index_name

    @component.output_types(documents=List[Document])
    def run(  # pylint: disable=too-many-arguments,too-many-positional-arguments
        self,
        query_sparse_embedding: SparseEmbedding,
        top_k: Optional[int] = None,
        filters: Optional[Dict[str, Any]] = None,
        scale_score: Optional[bool] = None,
        return_embedding: Optional[bool] = None,
    ) -> Dict[str, List[Document]]:
        """Run sparse retrieval for ``query_sparse_embedding``."""
        documents = self._document_store.sparse_embedding_retrieval(
            query_sparse_embedding,
            top_k=_given(top_k, self._top_k),
            filters=_given(filters, self._filters),
            scale_score=_given(scale_score, self._scale_score),
            return_embedding=_given(return_embedding, self._return_embedding),
            sparse_index_name=self._sparse_index_name,
        )
        return {"documents": documents}

    def to_dict(self) -> Dict[str, Any]:
        """Serialize the component (and its store) for pipeline persistence."""
        return default_to_dict(
            self,
            document_store=self._document_store.to_dict(),
            top_k=self._top_k,
            filters=self._filters,
            scale_score=self._scale_score,
            return_embedding=self._return_embedding,
            sparse_index_name=self._sparse_index_name,
        )

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "VelesDBSparseEmbeddingRetriever":
        """Rebuild the component (and its store) from a serialized pipeline."""
        return _store_from_dict(cls, data)


@component
class VelesDBHybridRetriever:
    """Retrieves documents from a :class:`VelesDBDocumentStore` by a dense and
    a sparse embedding at once, the two rankings fused by the engine by
    reciprocal rank fusion with k = 60, the engine's default. The engine has
    other strategies; the store does not expose the choice, so the retriever
    takes no fusion parameter.

    Connect a dense embedder's ``embedding`` to ``query_embedding`` and a
    sparse embedder's ``sparse_embedding`` to ``query_sparse_embedding``;
    see :meth:`VelesDBDocumentStore.hybrid_retrieval`. ``top_k``,
    ``filters`` and ``return_embedding`` set at construction can be
    overridden per ``run``.
    """

    def __init__(  # pylint: disable=too-many-arguments,too-many-positional-arguments
        self,
        document_store: VelesDBDocumentStore,
        top_k: int = 10,
        filters: Optional[Dict[str, Any]] = None,
        return_embedding: bool = False,
        sparse_index_name: Optional[str] = None,
    ) -> None:
        self._document_store = document_store
        self._top_k = require_count("top_k", top_k, minimum=0)
        self._filters = filters
        self._return_embedding = return_embedding
        self._sparse_index_name = sparse_index_name

    @component.output_types(documents=List[Document])
    def run(  # pylint: disable=too-many-arguments,too-many-positional-arguments
        self,
        query_embedding: List[float],
        query_sparse_embedding: SparseEmbedding,
        top_k: Optional[int] = None,
        filters: Optional[Dict[str, Any]] = None,
        return_embedding: Optional[bool] = None,
    ) -> Dict[str, List[Document]]:
        """Run hybrid retrieval for the two query embeddings."""
        documents = self._document_store.hybrid_retrieval(
            query_embedding,
            query_sparse_embedding,
            top_k=_given(top_k, self._top_k),
            filters=_given(filters, self._filters),
            return_embedding=_given(return_embedding, self._return_embedding),
            sparse_index_name=self._sparse_index_name,
        )
        return {"documents": documents}

    def to_dict(self) -> Dict[str, Any]:
        """Serialize the component (and its store) for pipeline persistence."""
        return default_to_dict(
            self,
            document_store=self._document_store.to_dict(),
            top_k=self._top_k,
            filters=self._filters,
            return_embedding=self._return_embedding,
            sparse_index_name=self._sparse_index_name,
        )

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "VelesDBHybridRetriever":
        """Rebuild the component (and its store) from a serialized pipeline."""
        return _store_from_dict(cls, data)


def _given(value: Any, default: Any) -> Any:
    """*value*, or *default* when it is ``None`` (a ``run`` argument not given)."""
    return default if value is None else value
