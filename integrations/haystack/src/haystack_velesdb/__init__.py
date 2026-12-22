"""Haystack 2.x DocumentStore integration for VelesDB."""

from haystack_velesdb.document_store import VelesDBDocumentStore
from haystack_velesdb.retriever import (
    VelesDBEmbeddingRetriever,
    VelesDBHybridRetriever,
    VelesDBSparseEmbeddingRetriever,
)

__all__ = [
    "VelesDBDocumentStore",
    "VelesDBEmbeddingRetriever",
    "VelesDBHybridRetriever",
    "VelesDBSparseEmbeddingRetriever",
]
__version__ = "8.2.0"
