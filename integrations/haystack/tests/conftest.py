"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
from typing import List

import pytest

DIMENSION = 8


def embed(text: str) -> List[float]:
    """A deterministic vector for ``text``: no model, same text same vector."""
    digest = hashlib.sha256(text.encode("utf-8")).digest()
    return [(byte + 1) / 256.0 for byte in digest[:DIMENSION]]


@pytest.fixture
def make_store(tmp_path):
    """Build a ``VelesDBDocumentStore`` on this test's own database directory.

    Two stores made by one test share the directory: the second reopens what
    the first wrote.
    """
    from haystack_velesdb import VelesDBDocumentStore

    def _make(collection_name: str = "docs", **kwargs):
        kwargs.setdefault("embedding_dim", DIMENSION)
        return VelesDBDocumentStore(
            path=str(tmp_path / "db"), collection_name=collection_name, **kwargs
        )

    return _make
