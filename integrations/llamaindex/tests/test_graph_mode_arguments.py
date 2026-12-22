"""A graph retriever refuses the arguments of the mode it does not run.

Before: ``mode="native"`` accepted ``server_url``, ``timeout_ms`` and
``collection_name`` and ignored them, and ``mode="rest"`` did the same with
``db_path`` and ``graph_collection_name``: a retriever built with the
other mode's arguments did not do what they asked, silently (review r2 L2).
"""

from __future__ import annotations

import pytest
from llama_index.core import VectorStoreIndex
from llama_index.core.embeddings import MockEmbedding
from llama_index.core.schema import TextNode

from llamaindex_velesdb import GraphRetriever


@pytest.fixture
def index(make_store):
    store = make_store()
    store.add([TextNode(id_="a", text="a", embedding=[1.0, 1.0, 1.0, 1.0])])
    store.client.create_graph_collection("kg")
    return VectorStoreIndex.from_vector_store(store, embed_model=MockEmbedding(embed_dim=4))


REST_ONLY = {
    "server_url": "http://127.0.0.1:9",
    "timeout_ms": 50,
    "collection_name": "other",
}
NATIVE_ONLY = {"db_path": "/nonexistent", "graph_collection_name": "kg"}


@pytest.mark.parametrize("name", sorted(REST_ONLY))
def test_native_mode_refuses_a_rest_argument(index, name):
    with pytest.raises(ValueError) as refusal:
        GraphRetriever(index=index, graph_collection_name="kg", **{name: REST_ONLY[name]})

    assert name in str(refusal.value) and "mode='rest'" in str(refusal.value)


@pytest.mark.parametrize("name", sorted(NATIVE_ONLY))
def test_rest_mode_refuses_a_native_argument(index, name):
    with pytest.raises(ValueError) as refusal:
        GraphRetriever(
            index=index, mode="rest", server_url="http://127.0.0.1:9",
            **{name: NATIVE_ONLY[name]},
        )

    assert name in str(refusal.value) and "mode='native'" in str(refusal.value)


def test_each_mode_takes_its_own_arguments(index):
    GraphRetriever(index=index, graph_collection_name="kg", db_path=None)
    GraphRetriever(index=index, mode="rest", **REST_ONLY)
