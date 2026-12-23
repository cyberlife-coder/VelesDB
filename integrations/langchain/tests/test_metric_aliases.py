"""A metric alias core reads is accepted by the store, as the binding accepts it."""

from __future__ import annotations

import pytest

from langchain_velesdb.security import SecurityError


@pytest.mark.parametrize("alias, canonical", [("l2", "euclidean"), ("ip", "dot"), ("COSINE", "cosine")])
def test_the_store_creates_the_collection_core_would(make_store, alias, canonical):
    store = make_store(metric=alias)
    store.add_texts(["alpha", "beta"])

    assert store._collection.info()["metric"] == canonical
    assert store.get_collection_info()["metric"] == canonical


def test_a_distance_alias_ranks_as_its_metric_does(make_store):
    store = make_store(metric="l2")
    store.add_texts(["alpha", "beta", "gamma"])

    hits = store.similarity_search_with_score("alpha", k=3)
    relevances = store.similarity_search_with_relevance_scores("alpha", k=3)

    # The raw score is the Euclidean distance: closest first, ascending.
    assert hits[0][0].page_content == "alpha"
    assert [score for _, score in hits] == sorted(score for _, score in hits)
    # The relevance is its similarity: closest first, descending.
    assert relevances[0][0].page_content == "alpha"
    assert [r for _, r in relevances] == sorted((r for _, r in relevances), reverse=True)


def test_an_unknown_metric_is_still_refused(make_store):
    with pytest.raises(SecurityError, match="Invalid metric"):
        make_store(metric="manhattan")
