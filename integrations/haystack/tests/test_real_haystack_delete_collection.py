"""``delete_collection()`` drops the collection and the store's handle together.

Dropping it through the database left the store bound to the dropped
collection (review r2 M1). The next write creates it again from the store's
settings.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402


def _doc(key):
    return Document(id=key, content=key, embedding=embed(key))


def test_it_drops_the_collection_and_the_next_write_creates_it_again(make_store):
    store = make_store()
    store.write_documents([_doc("a"), _doc("b")])

    assert store.delete_collection() is True
    assert store.count_documents() == 0

    store.write_documents([_doc("c")])

    assert [doc.id for doc in store.filter_documents()] == ["c"]
    assert [doc.id for doc in make_store().filter_documents()] == ["c"]


def test_without_a_collection_it_drops_nothing(make_store):
    assert make_store().delete_collection() is False
