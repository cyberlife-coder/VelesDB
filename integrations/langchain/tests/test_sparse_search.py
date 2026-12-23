"""A dense+sparse search is run as asked, or fails as the engine failed.

Before: any failure of the hybrid search — the collection has no sparse
index, the named index does not exist — was logged and answered with the
dense results, as if ``sparse_vector`` had not been passed.
"""

from __future__ import annotations

import pytest

TEXTS = ["alpha", "beta", "gamma", "delta"]
SPARSE = [{4: 1.0}, {4: 2.0}, {7: 1.0}, {4: 3.0, 7: 1.0}]
GROUP_B = {"condition": {"type": "eq", "field": "group", "value": "b"}}


@pytest.fixture
def sparse_store(make_store):
    store = make_store()
    store.add_texts(
        TEXTS,
        metadatas=[{"group": "a"}, {"group": "b"}, {"group": "a"}, {"group": "b"}],
        sparse_vectors=SPARSE,
    )
    return store


@pytest.fixture
def dense_store(make_store):
    store = make_store()
    store.add_texts(TEXTS)
    return store


SEARCHES = {
    "similarity_search": lambda s, **kw: s.similarity_search("alpha", k=4, **kw),
    "similarity_search_with_score": lambda s, **kw: s.similarity_search_with_score(
        "alpha", k=4, **kw
    ),
    "similarity_search_with_relevance_scores": lambda s, **kw: (
        s.similarity_search_with_relevance_scores("alpha", k=4, **kw)
    ),
}


@pytest.mark.parametrize("name", sorted(SEARCHES))
def test_a_sparse_search_on_a_collection_without_a_sparse_index_raises(dense_store, name):
    with pytest.raises(ValueError, match="Sparse index"):
        SEARCHES[name](dense_store, sparse_vector={4: 1.0})


@pytest.mark.parametrize("name", sorted(SEARCHES))
def test_a_sparse_search_in_an_index_that_does_not_exist_raises(sparse_store, name):
    with pytest.raises(ValueError, match="Sparse index 'nope' not found"):
        SEARCHES[name](sparse_store, sparse_vector={4: 1.0}, sparse_index_name="nope")


def test_a_sparse_search_keeps_its_filter(sparse_store):
    found = sparse_store.similarity_search(
        "alpha", k=4, sparse_vector={4: 1.0}, filter=GROUP_B
    )

    assert sorted(doc.page_content for doc in found) == ["beta", "delta"]


def test_a_quality_asked_for_next_to_a_sparse_vector_is_refused(sparse_store):
    with pytest.raises(ValueError, match="search_quality cannot be combined"):
        sparse_store.similarity_search(
            "alpha", k=4, sparse_vector={4: 1.0}, search_quality="accurate"
        )


def test_a_sparse_index_name_without_a_sparse_vector_is_refused(sparse_store):
    with pytest.raises(ValueError, match="sparse_index_name"):
        sparse_store.similarity_search("alpha", k=4, sparse_index_name="bge")


def test_the_stores_default_quality_is_for_dense_searches(make_store):
    store = make_store(search_quality="accurate")
    store.add_texts(TEXTS, sparse_vectors=SPARSE)

    found = store.similarity_search("alpha", k=4, sparse_vector={4: 1.0})

    assert len(found) == 4
