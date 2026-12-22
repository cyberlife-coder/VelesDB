"""A metric alias core reads is accepted by the store, as the binding accepts it."""

from __future__ import annotations

import pytest
from conftest import embed, text_node
from llama_index.core.vector_stores.types import VectorStoreQuery

from llamaindex_velesdb.security import SecurityError


@pytest.mark.parametrize("alias, canonical", [("l2", "euclidean"), ("ip", "dot"), ("COSINE", "cosine")])
def test_the_store_creates_the_collection_core_would(make_store, alias, canonical):
    store = make_store(metric=alias)
    store.add([text_node("alpha"), text_node("beta")])

    assert store._collection.info()["metric"] == canonical


def test_a_distance_alias_ranks_as_its_metric_does(make_store):
    store = make_store(metric="l2")
    store.add([text_node("alpha"), text_node("beta"), text_node("gamma")])

    result = store.query(VectorStoreQuery(query_embedding=embed("alpha"), similarity_top_k=3))

    assert result.ids[0] == "alpha"
    assert result.similarities == sorted(result.similarities, reverse=True)


def test_an_unknown_metric_is_still_refused(make_store):
    with pytest.raises(SecurityError, match="Invalid metric"):
        make_store(metric="manhattan")
