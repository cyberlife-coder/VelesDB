"""``VelesDBVectorStore.client``: the database handle, without a private call."""

from __future__ import annotations

import velesdb
from langchain_core.embeddings import DeterministicFakeEmbedding

from langchain_velesdb import VelesDBVectorStore


def _store(tmp_path) -> VelesDBVectorStore:
    return VelesDBVectorStore(
        embedding=DeterministicFakeEmbedding(size=8),
        path=str(tmp_path),
        collection_name="docs",
    )


def test_the_client_is_the_stores_database(tmp_path):
    store = _store(tmp_path)

    assert isinstance(store.client, velesdb.Database)
    assert store.client is store.client


def test_a_graph_collection_created_through_the_client_is_the_stores(tmp_path):
    store = _store(tmp_path)
    store.add_texts(["alpha"])

    store.client.create_graph_collection("kg")

    assert sorted(store.client.list_collections()) == ["docs", "kg"]


def test_reading_the_client_creates_no_collection(tmp_path):
    store = _store(tmp_path)

    assert store.client.list_collections() == []
