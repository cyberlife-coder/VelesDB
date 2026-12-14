"""The streaming inserts have a public prerequisite: ``enable_streaming()``.

Before: ``stream_insert`` and ``add_texts_streaming`` forwarded to the
engine's streaming channel, which refuses a collection it was not enabled
on — and the store offered no way to enable it short of reaching for its
private collection. On a real ``velesdb`` both methods raised.
"""

from __future__ import annotations

import time

import pytest
import velesdb

TEXTS = ["alpha", "beta", "gamma"]
IDS = ["a", "b", "c"]
STREAMS = {
    "stream_insert": lambda s, **kw: s.stream_insert(TEXTS, ids=IDS, **kw),
    "add_texts_streaming": lambda s, **kw: s.add_texts_streaming(TEXTS, ids=IDS, batch_size=2, **kw),
}


def _readable(store, ids, timeout_s: float = 5.0):
    """The documents stored under ``ids``, polled: the channel merges asynchronously."""
    deadline = time.monotonic() + timeout_s
    found = store.get_by_ids(ids)
    while len(found) < len(ids) and time.monotonic() < deadline:
        time.sleep(0.02)
        found = store.get_by_ids(ids)
    return sorted(document.page_content for document in found)


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_a_fresh_store_streams_after_enable_streaming(make_store, name):
    store = make_store()
    store.enable_streaming()

    STREAMS[name](store)

    assert _readable(store, IDS) == sorted(TEXTS)


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_a_store_with_a_collection_streams_after_enable_streaming(make_store, name):
    store = make_store()
    store.add_texts(["first"], ids=["z"])
    store.enable_streaming()

    STREAMS[name](store)

    assert _readable(store, IDS + ["z"]) == sorted(TEXTS + ["first"])


def test_enable_streaming_takes_the_engine_configuration(make_store):
    store = make_store()
    store.enable_streaming(velesdb.StreamingIngestConfig(batch_size=2, flush_interval_ms=10))

    store.stream_insert(TEXTS, ids=IDS)

    assert _readable(store, IDS) == sorted(TEXTS)


def test_enable_streaming_creates_no_collection(make_store):
    store = make_store()

    store.enable_streaming()

    assert store._get_db().list_collections() == []


@pytest.mark.parametrize("name", sorted(STREAMS))
def test_without_enable_streaming_the_engine_refusal_is_raised(make_store, name):
    store = make_store()

    with pytest.raises(RuntimeError, match="streaming is not configured"):
        STREAMS[name](store)


@pytest.mark.parametrize("batch_size", [0, -1])
def test_a_batch_size_that_holds_nothing_is_refused_and_nothing_is_written(make_store, batch_size):
    """Before: ``-1`` returned the ids and wrote nothing, ``0`` raised from ``range()``."""
    store = make_store()
    store.enable_streaming()

    with pytest.raises(ValueError, match="batch_size must be at least 1"):
        store.add_texts_streaming(TEXTS, ids=IDS, batch_size=batch_size)

    store.flush()
    assert store.get_by_ids(IDS) == []
