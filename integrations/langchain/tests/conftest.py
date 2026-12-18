"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
from pathlib import Path
from typing import List

import pytest
from langchain_core.embeddings import Embeddings

from velesdb_common.testing import require_installed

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


@pytest.fixture(scope="session")
def answers_aggregates(tmp_path_factory) -> bool:
    """Whether this ``velesdb`` returns an aggregate's rows from ``Collection.query``.

    The published 8.2.0 wheel answers with the collection's points. A test
    that reads an aggregate asserts the rows here and the store's refusal
    there; it never skips.
    """
    import velesdb
    from velesdb_common.aggregates import is_aggregate_row

    database = velesdb.Database(str(tmp_path_factory.mktemp("aggregate-probe")))
    database.create_collection("probe", dimension=2, metric="cosine")
    collection = database.get_collection("probe")
    collection.upsert([{"id": 1, "vector": [1.0, 0.0], "payload": {"cat": "a"}}])
    return all(is_aggregate_row(row) for row in collection.query("SELECT COUNT(*) FROM probe"))


def pytest_sessionstart(session):
    """Stop before any test is collected when a distribution the package
    requires, directly or not, is missing or does not import."""
    require_installed(Path(__file__).resolve().parents[1] / "pyproject.toml")
