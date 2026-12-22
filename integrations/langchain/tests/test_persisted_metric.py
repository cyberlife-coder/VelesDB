"""A store's metric is its collection's, or the store says so.

The constructor's ``metric`` was used to create the collection and, from
then on, to decide which way a score points. Opening a Euclidean collection
with the default ``metric="cosine"`` left the store believing a distance was
a similarity: relevance scores came out inverted, with no error anywhere.
"""

from __future__ import annotations

import pytest


@pytest.fixture
def euclidean_database(make_store):
    writer = make_store(metric="euclidean")
    writer.add_texts(["alpha", "beta", "gamma"])
    writer.flush()


OPENERS = {
    "similarity_search": lambda s: s.similarity_search("alpha"),
    "add_texts": lambda s: s.add_texts(["delta"]),
    "get_by_ids": lambda s: s.get_by_ids(["1"]),
    "delete": lambda s: s.delete(["1"]),
    "is_empty": lambda s: s.is_empty(),
    "get_collection_info": lambda s: s.get_collection_info(),
}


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
    store = make_store(metric=metric)

    relevances = store.similarity_search_with_relevance_scores("alpha", k=3)

    assert relevances[0][0].page_content == "alpha"
    assert [r for _, r in relevances] == sorted((r for _, r in relevances), reverse=True)


def test_a_collection_that_stores_no_vector_has_no_metric_to_differ_from(make_store):
    store = make_store(collection_name="notes", metric="euclidean")
    store.create_metadata_collection("notes")

    assert store.is_metadata_only() is True
