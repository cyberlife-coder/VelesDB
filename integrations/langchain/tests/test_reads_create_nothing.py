"""A read never creates a collection, and a reopened store reads what is stored.

Before: a search called ``_get_collection(dimension)``, which creates the
collection it does not find — asking a fresh store a question left an empty
collection on disk, of the dimension of the question. And the paths that did
not create looked at ``self._collection`` only, which is ``None`` until the
instance has written: a store opened on an existing database answered
``get_by_ids`` with ``[]``, ``delete`` with ``False`` and ``is_empty`` with
``True`` for a collection full of documents.
"""

from __future__ import annotations

import pytest

from .conftest import HashEmbeddings

QUERY_VECTOR = HashEmbeddings().embed_query("alpha")

READS = {
    "similarity_search": lambda s: s.similarity_search("alpha"),
    "similarity_search_with_score": lambda s: s.similarity_search_with_score("alpha"),
    "similarity_search_with_relevance_scores": lambda s: s.similarity_search_with_relevance_scores("alpha"),
    "similarity_search_with_filter": lambda s: s.similarity_search_with_filter("alpha"),
    "similarity_search_with_ef": lambda s: s.similarity_search_with_ef("alpha"),
    "similarity_search_ids": lambda s: s.similarity_search_ids("alpha"),
    "similarity_search_by_vector": lambda s: s.similarity_search_by_vector(QUERY_VECTOR),
    "max_marginal_relevance_search": lambda s: s.max_marginal_relevance_search("alpha"),
    "hybrid_search": lambda s: s.hybrid_search("alpha"),
    "batch_search": lambda s: s.batch_search(["alpha", "beta"]),
    "batch_search_with_score": lambda s: s.batch_search_with_score(["alpha"]),
    "multi_query_search": lambda s: s.multi_query_search(["alpha", "beta"]),
    "multi_query_search_with_score": lambda s: s.multi_query_search_with_score(["alpha"]),
    "get_by_ids": lambda s: s.get_by_ids(["1"]),
    "scroll": lambda s: s.scroll()[0],
}

STATE = {
    "delete": lambda s: s.delete(["1"]),
    "get_collection_info": lambda s: s.get_collection_info(),
    "is_empty": lambda s: s.is_empty(),
    "is_metadata_only": lambda s: s.is_metadata_only(),
    "flush": lambda s: s.flush(),
}


@pytest.mark.parametrize("name", sorted(READS))
def test_a_search_on_a_store_with_no_collection_finds_nothing_and_creates_nothing(make_store, name):
    store = make_store()

    assert READS[name](store) in ([], [[]], [[], []])
    assert store._get_db().list_collections() == []


@pytest.mark.parametrize("name", sorted(STATE))
def test_asking_about_a_store_with_no_collection_creates_nothing(make_store, name):
    store = make_store()

    STATE[name](store)

    assert store._get_db().list_collections() == []


def test_a_store_with_no_collection_says_what_it_is(make_store):
    store = make_store()

    assert store.delete(["1"]) is False
    assert store.is_empty() is True
    assert store.is_metadata_only() is False
    assert store.get_collection_info()["point_count"] == 0


@pytest.fixture
def reopened(make_store):
    """A second store on a database the first one wrote and closed over."""
    writer = make_store()
    writer.add_texts(["alpha", "beta", "gamma"], ids=["1", "2", "doc-c"])
    writer.flush()
    return make_store()


def test_a_reopened_store_reads_what_is_stored(reopened):
    assert reopened.is_empty() is False
    assert reopened.get_collection_info()["point_count"] == 3
    assert sorted(d.page_content for d in reopened.get_by_ids(["1", "doc-c"])) == ["alpha", "gamma"]
    assert reopened.similarity_search("alpha", k=1)[0].page_content == "alpha"


def test_a_reopened_store_deletes_what_is_stored(reopened):
    assert reopened.delete(["1", "doc-c"]) is True
    assert [d.page_content for d in reopened.get_by_ids(["1", "2", "doc-c"])] == ["beta"]


def test_a_reopened_store_scrolls_and_runs_statements(reopened):
    assert sorted(d.page_content for d in reopened.scroll()[0]) == ["alpha", "beta", "gamma"]
    assert len(reopened.query("SELECT * FROM docs LIMIT 10")) == 3
    assert reopened.explain("SELECT * FROM docs LIMIT 10")
    assert len(reopened.contains_text_search("docs", "text", "alph")) == 1
