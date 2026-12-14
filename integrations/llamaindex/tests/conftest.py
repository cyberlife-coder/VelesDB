"""Fixtures for tests that run the store against the real ``velesdb`` binding."""

from __future__ import annotations

import hashlib
from typing import Any, List, Optional

import pytest
from llama_index.core.schema import TextNode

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
