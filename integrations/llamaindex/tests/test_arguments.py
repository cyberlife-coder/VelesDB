"""A keyword a method does not read is refused, on the methods that do not search.

Before: ``add``, ``add_bulk``, ``stream_insert``, ``add_streaming``,
``delete``, ``velesql`` and the constructor ended in ``**kwargs`` and read
at most one name from it. A misspelt ``sparse_vector=`` wrote the nodes
without their sparse vectors, ``add_bulk(sparse_vectors=...)`` dropped them,
and ``VelesDBVectorStore(colection_name=...)`` opened the default collection.
"""

from __future__ import annotations

import pytest
from llama_index.core.vector_stores.types import VectorStoreQuery

from conftest import embed, text_node

SPARSE = {4: 1.0}


def _nodes():
    return [text_node("n1", "the quick brown fox"), text_node("n2", "a lazy dog")]


def _sparse_hits(store):
    query = VectorStoreQuery(query_embedding=embed("the quick brown fox"), similarity_top_k=5)
    return sorted(store.query(query, sparse_vector=SPARSE).ids)


# ---------------------------------------------------------------------------
# Writes
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("method", ["add", "stream_insert", "add_streaming"])
def test_a_misspelt_sparse_vectors_is_refused_and_nothing_is_written(make_store, method):
    store = make_store()

    with pytest.raises(TypeError, match="unexpected keyword argument 'sparse_vector'"):
        getattr(store, method)(_nodes(), sparse_vector=[SPARSE, SPARSE])

    assert store.is_empty()


@pytest.mark.parametrize("method", ["add", "stream_insert", "add_streaming"])
def test_the_refusal_names_what_the_method_reads(make_store, method):
    with pytest.raises(TypeError, match="'sparse_vectors'"):
        getattr(make_store(), method)(_nodes(), sparse_vector=[SPARSE, SPARSE])


def test_add_bulk_refuses_the_sparse_vectors_it_cannot_write(make_store):
    store = make_store()

    with pytest.raises(TypeError, match="add_bulk.*'sparse_vectors'"):
        store.add_bulk(_nodes(), sparse_vectors=[SPARSE, SPARSE])

    assert store.is_empty()


def test_add_writes_the_sparse_vectors_it_is_given(make_store):
    store = make_store()

    store.add(_nodes(), sparse_vectors=[SPARSE, SPARSE])

    assert _sparse_hits(store) == ["n1", "n2"]


@pytest.mark.parametrize("method", ["add", "stream_insert", "add_streaming"])
def test_sparse_vectors_are_one_per_node(make_store, method):
    store = make_store()

    with pytest.raises(ValueError, match="sparse_vectors"):
        getattr(store, method)(_nodes(), sparse_vectors=[SPARSE])

    assert store.is_empty()


def test_delete_refuses_a_keyword_it_does_not_read(make_store):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match="delete.*'filters'"):
        store.delete("n1", filters={"group": "x"})

    assert len(store.get_nodes(["n1", "n2"])) == 2


# ---------------------------------------------------------------------------
# Reads
# ---------------------------------------------------------------------------


def test_get_nodes_refuses_a_keyword_it_does_not_read(make_store):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match="limit"):
        store.get_nodes(["n1"], limit=1)


def test_velesql_refuses_a_keyword_it_does_not_read(make_store):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match="velesql.*'limit'"):
        store.velesql("SELECT * FROM docs LIMIT 5", limit=1)


def test_match_query_refuses_a_keyword_before_the_engine_sees_it(make_store):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match=r"match_query\(\) got an unexpected keyword argument 'limit'"):
        store.match_query("MATCH (a) RETURN a LIMIT 1", limit=1)


def test_match_query_names_the_keywords_it_forwards(make_store):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match="'threshold', 'vector'"):
        store.match_query("MATCH (a) RETURN a LIMIT 1", limit=1)


# ---------------------------------------------------------------------------
# Constructor
# ---------------------------------------------------------------------------


def test_the_constructor_refuses_a_misspelt_parameter(make_store):
    with pytest.raises(TypeError, match="'colection'"):
        make_store(colection="other")


def test_the_constructor_still_takes_the_framework_fields(make_store):
    store = make_store(stores_text=True, flat_metadata=True)

    assert store.stores_text is True


def test_the_constructor_still_explains_the_removed_server_url(make_store):
    with pytest.raises(TypeError, match="server_url has been removed"):
        make_store(server_url="http://localhost:8080")


@pytest.mark.parametrize("method", ["explain", "explain_query"])
def test_explain_refuses_a_keyword_it_does_not_read(make_store, method):
    store = make_store()
    store.add(_nodes())

    with pytest.raises(TypeError, match=rf"{method}\(\) got an unexpected keyword argument 'limit'"):
        getattr(store, method)("SELECT * FROM docs LIMIT 5", limit=1)
