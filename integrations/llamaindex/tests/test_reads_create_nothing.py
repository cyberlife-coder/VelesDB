"""A read never creates a collection, and a reopened store reads what is stored.

Before: ``query`` and the other vector searches called
``_get_collection(dimension)``, which creates the collection it does not
find — asking a fresh store a question left an empty collection on disk, of
the dimension of the question. And the paths that did not create looked at
``self._collection`` only, which is ``None`` until the instance has written:
a store opened on an existing database answered ``get_nodes`` with ``[]``
and ``is_empty`` with ``True`` for a collection full of nodes.
"""

from __future__ import annotations

import pytest
from llama_index.core.vector_stores.types import VectorStoreQuery

from conftest import embed, text_node

VECTOR = embed("alpha")


def _query(store):
    return store.query(VectorStoreQuery(query_embedding=VECTOR, similarity_top_k=3))


def _batch(store):
    results = store.batch_query([VectorStoreQuery(query_embedding=VECTOR)])
    return [node for result in results for node in result.nodes]


READS = {
    "query": lambda s: _query(s).nodes,
    "hybrid_query": lambda s: s.hybrid_query("alpha", VECTOR).nodes,
    "text_query": lambda s: s.text_query("alpha").nodes,
    "batch_query": _batch,
    "multi_query_search": lambda s: s.multi_query_search([VECTOR, VECTOR]).nodes,
    "query_with_ef": lambda s: s.query_with_ef(VECTOR, ef_search=32).nodes,
    "query_ids": lambda s: s.query_ids(VECTOR),
    "get_nodes": lambda s: s.get_nodes(["1"]),
    "get_nodes_by_int_ids": lambda s: s.get_nodes_by_int_ids([1]),
    "scroll": lambda s: s.scroll()[0],
    "contains_text_search": lambda s: s.contains_text_search("docs", "text", "alph").nodes,
}

STATE = {
    "delete": lambda s: s.delete("1"),
    "get_collection_info": lambda s: s.get_collection_info(),
    "is_empty": lambda s: s.is_empty(),
    "is_metadata_only": lambda s: s.is_metadata_only(),
    "flush": lambda s: s.flush(),
}


@pytest.mark.parametrize("name", sorted(READS))
def test_a_read_on_a_store_with_no_collection_finds_nothing_and_creates_nothing(make_store, name):
    store = make_store()

    assert READS[name](store) == []
    assert store.client.list_collections() == []


@pytest.mark.parametrize("name", sorted(STATE))
def test_asking_about_a_store_with_no_collection_creates_nothing(make_store, name):
    store = make_store()

    STATE[name](store)

    assert store.client.list_collections() == []


def test_a_store_with_no_collection_says_what_it_is(make_store):
    store = make_store()

    assert store.is_empty() is True
    assert store.is_metadata_only() is False
    assert store.get_collection_info()["point_count"] == 0


@pytest.fixture
def reopened(make_store):
    """A second store on a database the first one wrote and closed over."""
    writer = make_store()
    writer.add([text_node("1", "alpha"), text_node("2", "beta"), text_node("doc-c", "gamma")])
    writer.flush()
    return make_store()


def test_a_reopened_store_reads_what_is_stored(reopened):
    assert reopened.is_empty() is False
    assert reopened.get_collection_info()["point_count"] == 3
    assert sorted(n.text for n in reopened.get_nodes(["1", "doc-c"])) == ["alpha", "gamma"]
    assert [n.text for n in reopened.get_nodes_by_int_ids([2])] == ["beta"]
    assert _query(reopened).nodes[0].text == "alpha"


def test_a_reopened_store_scrolls_and_runs_statements(reopened):
    assert sorted(n.text for n in reopened.scroll()[0]) == ["alpha", "beta", "gamma"]
    assert len(reopened.velesql("SELECT * FROM docs LIMIT 10").nodes) == 3
    assert reopened.explain("SELECT * FROM docs LIMIT 10")
    assert len(reopened.contains_text_search("docs", "text", "alph").nodes) == 1
    assert reopened.text_query("alpha").nodes[0].text == "alpha"


def test_a_reopened_store_deletes_and_flushes_what_is_stored(reopened):
    reopened.delete_nodes(["1"])
    reopened.flush()

    assert [n.text for n in reopened.get_nodes(["1", "2"])] == ["beta"]


def test_a_query_of_another_dimension_than_the_stored_one_is_refused(reopened):
    with pytest.raises(ValueError, match="dimension"):
        reopened.query(VectorStoreQuery(query_embedding=[0.1, 0.2, 0.3]))
