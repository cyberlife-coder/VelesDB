"""A graph retriever refuses the arguments of the mode it does not run.

Before: ``mode="native"`` accepted ``server_url`` and ``timeout_ms`` and
ignored them, and ``mode="rest"`` did the same with ``db_path`` and
``graph_collection_name``: a retriever built with the other mode's
arguments did not do what they asked, silently (review r2 L2).
"""

from __future__ import annotations

import pytest

from langchain_velesdb import GraphRetriever


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["a"], ids=["1"])
    built.client.create_graph_collection("kg")
    return built


REST_ONLY = {"server_url": "http://127.0.0.1:9", "timeout_ms": 50}
NATIVE_ONLY = {"db_path": "/nonexistent", "graph_collection_name": "kg"}


@pytest.mark.parametrize("name", sorted(REST_ONLY))
def test_native_mode_refuses_a_rest_argument(store, name):
    with pytest.raises(ValueError) as refusal:
        GraphRetriever(vector_store=store, graph_collection_name="kg", **{name: REST_ONLY[name]})

    assert name in str(refusal.value) and "mode='rest'" in str(refusal.value)


@pytest.mark.parametrize("name", sorted(NATIVE_ONLY))
def test_rest_mode_refuses_a_native_argument(store, name):
    with pytest.raises(ValueError) as refusal:
        GraphRetriever(
            vector_store=store, mode="rest", server_url="http://127.0.0.1:9",
            **{name: NATIVE_ONLY[name]},
        )

    assert name in str(refusal.value) and "mode='native'" in str(refusal.value)


def test_each_mode_takes_its_own_arguments(store):
    GraphRetriever(vector_store=store, graph_collection_name="kg", db_path=None)
    GraphRetriever(vector_store=store, mode="rest", **REST_ONLY)
