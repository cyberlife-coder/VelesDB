"""A streaming write that is refused creates no collection.

Before: ``add_texts_streaming`` checked ``batch_size`` only when it cut the
points into batches, after the collection had been created (and its
streaming enabled), and a streaming write on a store without
``enable_streaming()`` created the collection before the engine refused
the insert (review r2 L3). Every check now comes before the first side
effect: a refused write leaves the database as it was.
"""

from __future__ import annotations

import pytest

BAD_BATCH_SIZES = [(0, ValueError), (-1, ValueError), (True, TypeError), (1.5, TypeError)]


class _CountingEmbeddings:
    def __init__(self, inner):
        self.inner = inner
        self.calls = 0

    def embed_documents(self, texts):
        self.calls += 1
        return self.inner.embed_documents(texts)

    def embed_query(self, text):
        return self.inner.embed_query(text)


@pytest.mark.parametrize("batch_size, error", BAD_BATCH_SIZES)
def test_a_bad_batch_size_is_refused_before_anything_is_written(make_store, batch_size, error):
    store = make_store()
    store.enable_streaming()
    counting = _CountingEmbeddings(store._embedding)
    store._embedding = counting

    with pytest.raises(error, match="batch_size"):
        store.add_texts_streaming(["alpha"], batch_size=batch_size)

    assert store.client.list_collections() == []
    assert counting.calls == 0


@pytest.mark.parametrize(
    "write",
    [
        lambda s: s.add_texts_streaming(["alpha"]),
        lambda s: s.stream_insert(["alpha"]),
    ],
    ids=["add_texts_streaming", "stream_insert"],
)
def test_a_streaming_write_without_streaming_creates_no_collection(make_store, write):
    # Review r3 L1: the refusal came after ``embed_documents``, so a refused
    # call still paid for (and, with a hosted model, billed) the embedding.
    store = make_store()
    counting = _CountingEmbeddings(store._embedding)
    store._embedding = counting

    with pytest.raises(RuntimeError, match="streaming is not configured"):
        write(store)

    assert store.client.list_collections() == []
    assert counting.calls == 0, "a refused streaming write embeds nothing"


def test_streaming_enabled_on_the_stored_collection_is_the_engines_to_judge(make_store):
    """A stored collection may have streaming enabled without this store."""
    store = make_store()
    store.add_texts(["alpha"], ids=["1"])
    store.client.get_collection("docs").enable_streaming()

    reopened = make_store()
    assert len(reopened.add_texts_streaming(["beta"], ids=["2"])) == 1


class _FixedEmbeddings:
    """Embeddings that return the vectors given, whatever the texts."""

    def __init__(self, vectors):
        self.vectors = vectors

    def embed_documents(self, texts):
        return [list(vector) for vector in self.vectors[: len(texts)]]

    def embed_query(self, text):
        return list(self.vectors[0])


REFUSED_VECTORS = {
    "ragged": [[1.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
    "nan": [[float("nan"), 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]],
}
WRITERS = {
    "add_texts": lambda s: s.add_texts(["a", "b"]),
    "add_texts_bulk": lambda s: s.add_texts_bulk(["a", "b"]),
    "stream_insert": lambda s: s.stream_insert(["a", "b"]),
    "add_texts_streaming": lambda s: s.add_texts_streaming(["a", "b"]),
}


@pytest.mark.parametrize("vectors", sorted(REFUSED_VECTORS))
@pytest.mark.parametrize("writer", sorted(WRITERS))
def test_a_write_the_engine_refuses_leaves_no_collection_behind(make_store, writer, vectors):
    store = make_store()
    store.enable_streaming()
    store._embedding = _FixedEmbeddings(REFUSED_VECTORS[vectors])

    with pytest.raises(Exception):
        WRITERS[writer](store)

    assert store.client.list_collections() == []
    store._embedding = _FixedEmbeddings([[1.0, 0.0, 0.0, 0.0]] * 2)
    WRITERS[writer](store)
    store.flush()
    assert store.client.list_collections() == ["docs"]


def test_a_refused_write_to_a_stored_collection_keeps_it(make_store):
    store = make_store()
    store.add_texts(["alpha"], ids=["1"])
    dimension = len(store.embeddings.embed_query("alpha"))
    store._embedding = _FixedEmbeddings([[float("nan")] + [0.0] * (dimension - 1)] * 2)

    with pytest.raises(ValueError):
        store.add_texts(["a", "b"])

    assert [d.page_content for d in store.get_by_ids(["1"])] == ["alpha"]
