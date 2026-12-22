"""A query's sparse vector and quality are applied, or the query fails.

Before: a failed dense+sparse search was answered with the dense results and
a warning that the collection "does not have a sparse index" — whatever the
engine's error was; ``sparse_vector`` was refused next to metadata filters;
and ``search_quality`` was dropped as soon as a filter was set.
"""

from __future__ import annotations

import warnings

import pytest
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)

from conftest import embed, text_node

KEYS = ["alpha", "beta", "gamma", "delta"]
SPARSE = [{4: 1.0}, {4: 2.0}, {7: 1.0}, {4: 3.0, 7: 1.0}]
GROUP_B = MetadataFilters(
    filters=[MetadataFilter(key="group", operator=FilterOperator.EQ, value="b")]
)


def _nodes():
    return [text_node(key, group="ab"[index % 2]) for index, key in enumerate(KEYS)]


def _query(**fields):
    fields.setdefault("similarity_top_k", len(KEYS))
    return VectorStoreQuery(query_embedding=embed("alpha"), **fields)


@pytest.fixture
def sparse_store(make_store):
    store = make_store()
    store.add(_nodes(), sparse_vectors=SPARSE)
    return store


@pytest.fixture
def dense_store(make_store):
    store = make_store()
    store.add(_nodes())
    return store


def test_a_sparse_query_on_a_collection_without_a_sparse_index_raises(dense_store):
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with pytest.raises(ValueError, match="Sparse index"):
            dense_store.query(_query(), sparse_vector={4: 1.0})


def test_a_sparse_query_in_an_index_that_does_not_exist_raises(sparse_store):
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with pytest.raises(ValueError, match="Sparse index 'nope' not found"):
            sparse_store.query(_query(), sparse_vector={4: 1.0}, sparse_index_name="nope")


def test_a_sparse_query_keeps_its_filters(sparse_store):
    result = sparse_store.query(_query(filters=GROUP_B), sparse_vector={4: 1.0})

    assert sorted(result.ids) == ["beta", "delta"]


def test_a_quality_is_applied_to_a_filtered_query(sparse_store, monkeypatch):
    asked = []
    from llamaindex_velesdb import search_ops

    real = search_ops.vector_search
    monkeypatch.setattr(
        search_ops,
        "vector_search",
        lambda *args, **options: asked.append(options) or real(*args, **options),
    )

    result = sparse_store.query(_query(filters=GROUP_B), search_quality="accurate")

    assert sorted(result.ids) == ["beta", "delta"]
    assert asked[0]["search_quality"] == "accurate"
    assert asked[0]["metadata_filter"] is not None


def test_the_stores_default_quality_is_applied_to_a_filtered_query(make_store, monkeypatch):
    asked = []
    from llamaindex_velesdb import search_ops

    real = search_ops.vector_search
    monkeypatch.setattr(
        search_ops,
        "vector_search",
        lambda *args, **options: asked.append(options) or real(*args, **options),
    )
    store = make_store(search_quality="accurate")
    store.add(_nodes(), sparse_vectors=SPARSE)

    store.query(_query(filters=GROUP_B))
    store.query(_query(), sparse_vector={4: 1.0})

    assert [options["search_quality"] for options in asked] == ["accurate", None]


def test_a_quality_asked_for_next_to_a_sparse_vector_is_refused(sparse_store):
    with pytest.raises(ValueError, match="search_quality cannot be combined"):
        sparse_store.query(_query(), sparse_vector={4: 1.0}, search_quality="accurate")


def test_a_sparse_index_name_without_a_sparse_vector_is_refused(sparse_store):
    with pytest.raises(ValueError, match="sparse_index_name"):
        sparse_store.query(_query(), sparse_index_name="bge")
