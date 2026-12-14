"""A read never creates a collection, and a store keeps its collection's metric.

Before: every method went through ``_get_collection()``, which creates the
collection it does not find — counting, filtering, searching or deleting on
a fresh store left an empty collection on disk. And the constructor's
``metric`` decided which way a score points whatever the stored collection's
metric was: a Euclidean collection opened with the default ``cosine`` had
its distances rescaled as cosine similarities.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402

VECTOR = embed("alpha")

READS = {
    "count_documents": lambda s: s.count_documents(),
    "filter_documents": lambda s: s.filter_documents(),
    "embedding_retrieval": lambda s: s.embedding_retrieval(VECTOR),
    "embedding_retrieval_fused": lambda s: s.embedding_retrieval(VECTOR, fusion="rrf"),
    "delete_documents": lambda s: s.delete_documents(["1"]),
    "flush": lambda s: s.flush(),
    "is_metadata_only": lambda s: s.is_metadata_only(),
}


def _docs(*contents: str):
    return [Document(id=c, content=c, embedding=embed(c)) for c in contents]


@pytest.mark.parametrize("name", sorted(READS))
def test_a_read_on_a_store_with_no_collection_finds_nothing_and_creates_nothing(make_store, name):
    store = make_store()

    assert READS[name](store) in (0, [], None, False)
    assert store._get_db().list_collections() == []


@pytest.fixture
def reopened(make_store):
    """A second store on a database the first one wrote and closed over."""
    writer = make_store()
    writer.write_documents(_docs("alpha", "beta", "gamma"))
    writer.flush()
    return make_store()


def test_a_reopened_store_reads_what_is_stored(reopened):
    assert reopened.count_documents() == 3
    assert sorted(d.content for d in reopened.filter_documents()) == ["alpha", "beta", "gamma"]
    assert reopened.embedding_retrieval(VECTOR, top_k=1)[0].content == "alpha"


def test_a_reopened_store_deletes_and_flushes_what_is_stored(reopened):
    reopened.delete_documents(["alpha"])
    reopened.flush()

    assert sorted(d.content for d in reopened.filter_documents()) == ["beta", "gamma"]


@pytest.fixture
def euclidean_database(make_store):
    writer = make_store(metric="euclidean")
    writer.write_documents(_docs("alpha", "beta", "gamma"))
    writer.flush()


OPENERS = dict(READS, write_documents=lambda s: s.write_documents(_docs("delta")))


@pytest.mark.parametrize("name", sorted(OPENERS))
def test_another_metric_than_the_stored_one_is_refused(make_store, euclidean_database, name):
    store = make_store()  # metric="cosine", the default

    with pytest.raises(ValueError) as refusal:
        OPENERS[name](store)

    message = str(refusal.value)
    assert "'docs'" in message and "'euclidean'" in message and "'cosine'" in message
    assert "metric='euclidean'" in message


@pytest.mark.parametrize("metric", ["euclidean", "l2", "L2"])
def test_the_stored_metric_under_any_of_its_names_is_accepted(make_store, euclidean_database, metric):
    found = make_store(metric=metric).embedding_retrieval(VECTOR, top_k=3)

    assert found[0].content == "alpha"
    assert [d.score for d in found] == sorted((d.score for d in found), reverse=True)


@pytest.mark.parametrize("name", sorted(OPENERS))
def test_another_embedding_dim_than_the_stored_one_is_refused(make_store, euclidean_database, name):
    """Before: ``embedding_dim=99`` on a collection of dimension 8 was accepted (review p10)."""
    store = make_store(metric="euclidean", embedding_dim=99)

    with pytest.raises(ValueError) as refusal:
        OPENERS[name](store)

    message = str(refusal.value)
    assert "'docs'" in message and "99" in message
    assert "embedding_dim=8" in message
