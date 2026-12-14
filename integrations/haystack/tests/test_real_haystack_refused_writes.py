"""A refused write leaves the database as it was (review r2 L2).

Before: the three write methods created the collection first, then refused
a document without an embedding, a vector of another length or a value the
engine refuses (NaN) — leaving an empty collection behind — and a
``batch_size`` of 0 was refused only after the collection existed. On
velesdb 8.2.0 a streamed vector of another length came back as "streaming
is not configured". Now what can be checked is checked before anything is
created, a collection the call created is dropped again when the engine
refuses the write, and a stored collection is never dropped.
"""

from __future__ import annotations

import math
import time

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

import velesdb  # noqa: E402
from haystack import Document  # noqa: E402

from .conftest import DIMENSION  # noqa: E402

GOOD = [0.5] * DIMENSION
METHODS = ["write_documents", "stream_insert", "write_documents_streaming"]
CASES = {
    "no-embedding": ([Document(id="x", content="x")], ValueError),
    "other-length": ([Document(id="x", content="x", embedding=GOOD[:-1])], velesdb.DimensionMismatchError),
    "ragged": (
        [Document(id="x", content="x", embedding=GOOD), Document(id="y", content="y", embedding=GOOD[:-1])],
        velesdb.DimensionMismatchError,
    ),
    "not-finite": ([Document(id="x", content="x", embedding=[math.nan] + GOOD[1:])], ValueError),
}


@pytest.mark.parametrize("case", sorted(CASES))
@pytest.mark.parametrize("method", METHODS)
def test_a_refused_first_write_leaves_no_collection(make_store, method, case):
    documents, error = CASES[case]
    store = make_store()
    if method != "write_documents":
        store.enable_streaming()

    with pytest.raises(error):
        getattr(store, method)(documents)

    assert store._get_db().list_collections() == []
    assert getattr(store, method)([Document(id="z", content="z", embedding=GOOD)]) == 1
    assert _count_when_merged(store, 1) == 1


def _count_when_merged(store, count, timeout_s: float = 5.0):
    """The stored count, polled: the streaming channel merges asynchronously."""
    deadline = time.monotonic() + timeout_s
    while store.count_documents() < count and time.monotonic() < deadline:
        time.sleep(0.02)
    return store.count_documents()


def test_a_batch_size_that_holds_nothing_is_refused_before_the_collection_exists(make_store):
    store = make_store()

    with pytest.raises(ValueError, match="batch_size must be at least 1, got 0"):
        store.write_documents_streaming([Document(id="x", content="x", embedding=GOOD)], batch_size=0)

    assert store._get_db().list_collections() == []


@pytest.mark.parametrize("method", METHODS)
def test_a_vector_of_another_length_is_named_on_a_stored_collection(make_store, method):
    """On 8.2.0 the streaming paths answered "streaming is not configured"."""
    store = make_store()
    store.write_documents([Document(id="a", content="a", embedding=GOOD)])

    with pytest.raises(velesdb.DimensionMismatchError, match=f"Expected {DIMENSION} dimensions"):
        getattr(store, method)([Document(id="x", content="x", embedding=GOOD[:-1])])

    assert store._get_db().list_collections() == ["docs"]
    assert [doc.id for doc in store.filter_documents()] == ["a"]


def test_a_write_the_engine_refuses_keeps_a_stored_collection(make_store):
    store = make_store()
    store.write_documents([Document(id="a", content="a", embedding=GOOD)])

    with pytest.raises(ValueError):
        store.write_documents([Document(id="x", content="x", embedding=[math.nan] + GOOD[1:])])

    assert [doc.id for doc in store.filter_documents()] == ["a"]
