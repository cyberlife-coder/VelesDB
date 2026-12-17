"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
import importlib
import os
from typing import List

import pytest
from langchain_core.embeddings import Embeddings

DIMENSION = 8


def _require_the_dev_extra() -> None:
    """Refuse to run where the `dev` extra is installed and classic
    ``langchain`` does not import (review r5 L2).

    The memory tests skip without classic ``langchain``, which only the
    `dev` extra brings. scripts/run-integration-suite.py installs that
    extra and says so (``VELESDB_SUITE_EXTRAS``); there a skip would hide
    the memory tests from CI, so a missing import is an error instead.
    """
    if "dev" not in os.environ.get("VELESDB_SUITE_EXTRAS", "").split(","):
        return
    try:
        importlib.import_module("langchain.memory.chat_memory")
    except ImportError as exc:
        raise pytest.UsageError(
            "the dev extra is installed (VELESDB_SUITE_EXTRAS) and declares classic "
            f"langchain, which does not import ({exc}): the memory tests would be "
            "skipped, so the suite does not run"
        ) from exc


_require_the_dev_extra()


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
