"""One answer for ``filter={}`` on every search method, and one filter per call.

Before: ``batch_search``, ``batch_search_with_score``, ``hybrid_search``,
``text_search`` and ``similarity_search_with_filter(metadata_filter={})``
read ``{}`` as "no filter" (``if filter:``), while ``similarity_search``,
``multi_query_search`` and ``scroll`` handed it to the engine, which raised
"Invalid filter: missing field condition" — and only on a store with a
collection (review L1). ``similarity_search_with_filter(metadata_filter=F,
filter=G)`` dropped ``G`` and validated neither ``k`` nor the text (L2).
"""

from __future__ import annotations

import pytest

from .conftest import HashEmbeddings

EMPTY = {}
VECTOR = HashEmbeddings().embed_query("alpha")

SEARCHES = {
    "similarity_search": lambda s: s.similarity_search("alpha", filter=EMPTY),
    "similarity_search_with_score": lambda s: s.similarity_search_with_score("alpha", filter=EMPTY),
    "similarity_search_with_relevance_scores": lambda s: s.similarity_search_with_relevance_scores("alpha", filter=EMPTY),
    "similarity_search_by_vector": lambda s: s.similarity_search_by_vector(VECTOR, filter=EMPTY),
    "max_marginal_relevance_search": lambda s: s.max_marginal_relevance_search("alpha", filter=EMPTY),
    "similarity_search_with_filter": lambda s: s.similarity_search_with_filter("alpha", metadata_filter=EMPTY),
    "similarity_search_with_ef": lambda s: s.similarity_search_with_ef("alpha", filter=EMPTY),
    "similarity_search_ids": lambda s: s.similarity_search_ids("alpha", filter=EMPTY),
    "hybrid_search": lambda s: s.hybrid_search("alpha", filter=EMPTY),
    "text_search": lambda s: s.text_search("alpha", filter=EMPTY),
    "batch_search": lambda s: s.batch_search(["alpha"], filter=EMPTY),
    "batch_search_with_score": lambda s: s.batch_search_with_score(["alpha"], filter=EMPTY),
    "multi_query_search": lambda s: s.multi_query_search(["alpha"], filter=EMPTY),
    "multi_query_search_with_score": lambda s: s.multi_query_search_with_score(["alpha"], filter=EMPTY),
    "scroll": lambda s: s.scroll(filter=EMPTY),
}


@pytest.fixture
def written(make_store):
    store = make_store()
    store.add_texts(["alpha", "beta"], ids=["a", "b"])
    store.flush()
    return store


@pytest.mark.parametrize("name", sorted(SEARCHES))
@pytest.mark.parametrize("stored", [True, False], ids=["with-collection", "no-collection"])
def test_an_empty_filter_is_refused_the_same_way_everywhere(make_store, written, name, stored):
    store = written if stored else make_store(collection_name="never_written")

    with pytest.raises(ValueError, match=r"filter=\{\} is no filter"):
        SEARCHES[name](store)


def test_two_filters_are_refused(written):
    one = {"condition": {"type": "eq", "field": "x", "value": 1}}

    with pytest.raises(ValueError, match="metadata_filter and filter"):
        written.similarity_search_with_filter("alpha", metadata_filter=one, filter=one)


@pytest.mark.parametrize("k", [0, -1])
def test_similarity_search_with_filter_validates_k(written, k):
    with pytest.raises(ValueError):
        written.similarity_search_with_filter("alpha", k=k)


def test_similarity_search_with_filter_validates_the_text(written):
    with pytest.raises(ValueError):
        written.similarity_search_with_filter("")


def test_the_alias_alone_still_filters(written):
    found = written.similarity_search_with_filter(
        "alpha", filter={"condition": {"type": "eq", "field": "_doc_id", "value": "b"}}
    )

    assert [d.id for d in found] == ["b"]
