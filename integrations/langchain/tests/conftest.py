"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
from typing import List

import pytest
from langchain_core.embeddings import Embeddings

DIMENSION = 8


class HashEmbeddings(Embeddings):
    """Deterministic embeddings: no model, the same text gives the same vector."""

    def embed_documents(self, texts: List[str]) -> List[List[float]]:
        return [self.embed_query(text) for text in texts]

    def embed_query(self, text: str) -> List[float]:
        digest = hashlib.sha256(text.encode("utf-8")).digest()
        return [(byte + 1) / 256.0 for byte in digest[:DIMENSION]]


@pytest.fixture
def make_store(tmp_path):
    """Build a ``VelesDBVectorStore`` on this test's own database directory.

    Two stores made by one test share the directory: the second reopens what
    the first wrote.
    """
    from langchain_velesdb import VelesDBVectorStore

    def _make(collection_name: str = "docs", **kwargs):
        return VelesDBVectorStore(
            embedding=HashEmbeddings(),
            path=str(tmp_path / "db"),
            collection_name=collection_name,
            **kwargs,
        )

    return _make
