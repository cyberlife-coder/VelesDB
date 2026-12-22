"""A streaming write that is refused creates no collection.

Before: ``add_streaming`` checked ``batch_size`` only when it cut the points
into batches, after the collection had been created (and its streaming
enabled), and a streaming write on a store without ``enable_streaming()``
created the collection before the engine refused the insert (review r2
L3). Every check now comes before the first side effect: a refused write
leaves the database as it was.
"""

from __future__ import annotations

import pytest

from conftest import text_node

BAD_BATCH_SIZES = [(0, ValueError), (-1, ValueError), (True, TypeError), (1.5, TypeError)]


@pytest.mark.parametrize("batch_size, error", BAD_BATCH_SIZES)
def test_a_bad_batch_size_is_refused_before_anything_is_written(make_store, batch_size, error):
    store = make_store()
    store.enable_streaming()

    with pytest.raises(error, match="batch_size"):
        store.add_streaming([text_node("1", "alpha")], batch_size=batch_size)

    assert store.client.list_collections() == []


@pytest.mark.parametrize(
    "write",
    [
        lambda s: s.add_streaming([text_node("1", "alpha")]),
        lambda s: s.stream_insert([text_node("1", "alpha")]),
    ],
    ids=["add_streaming", "stream_insert"],
)
def test_a_streaming_write_without_streaming_creates_no_collection(make_store, write):
    store = make_store()

    with pytest.raises(RuntimeError, match="streaming is not configured"):
        write(store)

    assert store.client.list_collections() == []


def test_streaming_enabled_on_the_stored_collection_is_the_engines_to_judge(make_store):
    """A stored collection may have streaming enabled without this store."""
    store = make_store()
    store.add([text_node("1", "alpha")])
    store.client.get_collection("docs").enable_streaming()

    reopened = make_store()
    assert reopened.add_streaming([text_node("2", "beta")]) == ["2"]


def _nodes(vectors):
    from llama_index.core.schema import TextNode

    return [TextNode(id_=str(i), text=str(i), embedding=list(v)) for i, v in enumerate(vectors)]


REFUSED_VECTORS = {
    "ragged": [[1.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
    "nan": [[float("nan"), 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]],
}
WRITERS = ("add", "add_bulk", "stream_insert", "add_streaming")


@pytest.mark.parametrize("vectors", sorted(REFUSED_VECTORS))
@pytest.mark.parametrize("writer", WRITERS)
def test_a_write_the_engine_refuses_leaves_no_collection_behind(make_store, writer, vectors):
    store = make_store()
    store.enable_streaming()

    with pytest.raises(Exception):
        getattr(store, writer)(_nodes(REFUSED_VECTORS[vectors]))

    assert store.client.list_collections() == []
    getattr(store, writer)(_nodes([[1.0, 0.0, 0.0, 0.0]] * 2))
    store.flush()
    assert store.client.list_collections() == ["docs"]


def test_a_refused_write_to_a_stored_collection_keeps_it(make_store):
    store = make_store()
    store.add([text_node("1", "alpha")])

    with pytest.raises(ValueError):
        store.add(_nodes(REFUSED_VECTORS["nan"]))

    assert [n.text for n in store.get_nodes(["1"])] == ["alpha"]
