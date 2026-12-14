"""The streaming writes have a public prerequisite: ``enable_streaming()``.

Before: ``stream_insert`` and ``write_documents_streaming`` forwarded to the
engine's streaming channel, which refuses a collection it was not enabled
on, and the only way to enable it was the store's private
``_get_collection()``.
"""

from __future__ import annotations

import time

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

import velesdb  # noqa: E402
from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402

IDS = ["a", "b", "c"]
STREAMS = {
    "stream_insert": lambda s: s.stream_insert(_documents()),
    "write_documents_streaming": lambda s: s.write_documents_streaming(_documents(), batch_size=2),
}


def _documents():
    return [Document(id=key, content=key, embedding=embed(key)) for key in IDS]


def _readable(store, count, timeout_s: float = 5.0):
    """The stored document ids, polled: the channel merges asynchronously."""
    deadline = time.monotonic() + timeout_s
    while store.count_documents() < count and time.monotonic() < deadline:
        time.sleep(0.02)
    return sorted(document.id for document in store.filter_documents())


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_a_fresh_store_streams_after_enable_streaming(make_store, name):
    store = make_store()
    store.enable_streaming()

    STREAMS[name](store)

    assert _readable(store, 3) == IDS


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_a_store_with_a_collection_streams_after_enable_streaming(make_store, name):
    store = make_store()
    store.write_documents([Document(id="z", content="z", embedding=embed("z"))])
    store.enable_streaming()

    STREAMS[name](store)

    assert _readable(store, 4) == IDS + ["z"]


def test_enable_streaming_takes_the_engine_configuration(make_store):
    store = make_store()
    store.enable_streaming(velesdb.StreamingIngestConfig(batch_size=2, flush_interval_ms=10))

    store.stream_insert(_documents())

    assert _readable(store, 3) == IDS


def test_enable_streaming_creates_no_collection(make_store):
    store = make_store()

    store.enable_streaming()

    assert store._get_db().list_collections() == []


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_without_enable_streaming_the_engine_refusal_is_raised(make_store, name):
    store = make_store()

    with pytest.raises(RuntimeError, match="streaming is not configured"):
        STREAMS[name](store)
