"""Two stores on one path in one process share one database handle.

Before: each store, graph loader and memory opened its own
``velesdb.Database``; the engine admits one per directory, so
``VelesDBVectorStore.from_dict(store.to_dict())`` failed with
``[VELES-031]`` while the first store was alive.
"""

from __future__ import annotations

import pytest
import velesdb
from llama_index.core import VectorStoreIndex
from llama_index.core.embeddings import MockEmbedding

from conftest import text_node
from llamaindex_velesdb import GraphRetriever, VelesDBVectorStore
from velesdb_common.ids import point_id


def test_a_store_rebuilt_from_its_dict_lives_beside_the_first(make_store):
    first = make_store()
    first.add([text_node("a")])

    second = VelesDBVectorStore.from_dict(first.to_dict())
    second.add([text_node("b")])

    assert sorted(node.node_id for node in first.get_nodes(["a", "b"])) == ["a", "b"]
    assert second.client is first.client


def test_a_store_per_collection_on_one_path(make_store):
    docs, notes = make_store("docs"), make_store("notes")

    docs.add([text_node("a")])
    notes.add([text_node("b")])

    assert [node.node_id for node in docs.get_nodes(["a", "b"])] == ["a"]
    assert [node.node_id for node in notes.get_nodes(["a", "b"])] == ["b"]


def _retriever(store, **kwargs):
    index = VectorStoreIndex.from_vector_store(store, embed_model=MockEmbedding(embed_dim=8))
    return GraphRetriever(index=index, mode="native", graph_collection_name="kg", **kwargs)


def test_a_graph_retriever_s_db_path_is_the_database_its_graph_is_read_from(make_store, tmp_path):
    """Before: with a store that opens its own database, ``db_path`` was
    ignored without a word — ``"/nonexistent/elsewhere"`` returned results."""
    store = make_store()
    store.add([text_node("a"), text_node("b")])
    store.client.create_graph_collection("kg")
    elsewhere = velesdb.Database(str(tmp_path / "elsewhere"))
    elsewhere.create_graph_collection("kg")
    graph = elsewhere.get_graph_collection("kg")
    for name in ("a", "b"):
        graph.upsert_node_payload(point_id(name), {})
    graph.add_edge({"id": 1, "source": point_id("a"), "target": point_id("b"), "label": "NEXT"})
    del graph, elsewhere

    own = _retriever(store, seed_k=1, db_path=store.path).retrieve("a")
    other = _retriever(store, seed_k=1, db_path=str(tmp_path / "elsewhere")).retrieve("a")

    assert [item.node.node_id for item in own] == ["a"], "the store's graph has no edge"
    assert [item.node.node_id for item in other] == ["a", "b"]


def test_a_db_path_that_holds_no_such_graph_is_an_error(make_store, tmp_path):
    store = make_store()
    store.add([text_node("a")])
    store.client.create_graph_collection("kg")

    with pytest.raises(ValueError, match="Graph collection 'kg' not found"):
        _retriever(store, db_path=str(tmp_path / "nowhere"))
