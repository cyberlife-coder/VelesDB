"""``delete_collection()`` through one store is seen by every store on the path.

Before (review r3 M1): each store kept its own handle. When store ``B``
dropped the collection, store ``A`` on the same path and collection still
counted the dropped documents, and ``A``'s next write failed on the
engine. A store built with another setting than the stored collection's
could not drop it at all (review r3 L3).
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402


def _doc(key):
    return Document(id=key, content=key, embedding=embed(key))


def test_a_drop_through_one_store_is_seen_by_the_other(make_store):
    a, b = make_store(), make_store()
    a.write_documents([_doc("a")])
    assert b.count_documents() == 1

    assert b.delete_collection() is True

    assert a.count_documents() == 0
    assert a.filter_documents() == []
    assert a.delete_collection() is False

    a.write_documents([_doc("b")])

    assert [doc.id for doc in b.filter_documents()] == ["b"]
    assert a.delete_collection() is True
    assert b.count_documents() == 0


def test_a_store_built_with_another_metric_drops_the_collection(make_store):
    make_store(metric="euclidean").write_documents([_doc("a")])
    other = make_store()

    assert other.delete_collection() is True
    assert other._get_db().get_collection("docs") is None
