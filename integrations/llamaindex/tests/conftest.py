"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
from pathlib import Path
from typing import Any, List, Optional

import pytest
from llama_index.core.schema import TextNode

from velesdb_common.testing import require_installed

DIMENSION = 8


def embed(text: str) -> List[float]:
    """A deterministic vector for ``text``: no model, same text same vector."""
    digest = hashlib.sha256(text.encode("utf-8")).digest()
    return [(byte + 1) / 256.0 for byte in digest[:DIMENSION]]


def text_node(node_id: str, text: Optional[str] = None, **metadata: Any) -> TextNode:
    """A ``TextNode`` with its embedding set from its text."""
    content = node_id if text is None else text
    return TextNode(id_=node_id, text=content, embedding=embed(content), metadata=metadata)


@pytest.fixture
def make_store(tmp_path):
    """Build a ``VelesDBVectorStore`` on this test's own database directory.

    Two stores made by one test share the directory: the second reopens what
    the first wrote.
    """
    from llamaindex_velesdb import VelesDBVectorStore

    def _make(collection_name: str = "docs", **kwargs):
        return VelesDBVectorStore(
            path=str(tmp_path / "db"), collection_name=collection_name, **kwargs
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
