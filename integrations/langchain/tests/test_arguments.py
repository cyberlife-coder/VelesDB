"""An argument a LangChain method accepts is honoured or refused.

Before: ``similarity_search("q", filter=...)`` — the call LangChain's own
retriever makes with ``search_kwargs={"filter": ...}`` — dropped the filter
in ``**kwargs`` and answered unfiltered, as did
``similarity_search_with_score``, ``similarity_search_with_relevance_scores``
and the two ``batch_search`` methods. Any misspelt option went the same way.
A ``metadatas`` or ``ids`` list shorter than the texts left the last texts
without metadata, or under generated ids.
"""

from __future__ import annotations

import math

import pytest

from .conftest import HashEmbeddings

ENGLISH = {"condition": {"type": "eq", "field": "lang", "value": "en"}}
VECTOR = HashEmbeddings().embed_query("alpha")


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(
        ["alpha", "beta", "gamma", "delta"],
        metadatas=[{"lang": "fr"}, {"lang": "en"}, {"lang": "fr"}, {"lang": "en"}],
    )
    return built


def _contents(found):
    """The page contents of whatever shape a search returns."""
    flat = []
    for item in found:
        if isinstance(item, list):
            flat.extend(_contents(item))
        else:
            flat.append((item[0] if isinstance(item, tuple) else item).page_content)
    return sorted(flat)


FILTERED = {
    "similarity_search": lambda s: s.similarity_search("alpha", k=4, filter=ENGLISH),
    "similarity_search_with_score": lambda s: s.similarity_search_with_score("alpha", k=4, filter=ENGLISH),
    "similarity_search_with_relevance_scores": lambda s: s.similarity_search_with_relevance_scores(
        "alpha", k=4, filter=ENGLISH
    ),
    "batch_search": lambda s: s.batch_search(["alpha", "gamma"], k=4, filter=ENGLISH),
    "batch_search_with_score": lambda s: s.batch_search_with_score(["alpha"], k=4, filter=ENGLISH),
    "retriever": lambda s: s.as_retriever(search_kwargs={"k": 4, "filter": ENGLISH}).invoke("alpha"),
    "retriever_threshold": lambda s: s.as_retriever(
        search_type="similarity_score_threshold",
        search_kwargs={"k": 4, "filter": ENGLISH, "score_threshold": 0.0},
    ).invoke("alpha"),
    "retriever_mmr": lambda s: s.as_retriever(
        search_type="mmr", search_kwargs={"k": 4, "filter": ENGLISH}
    ).invoke("alpha"),
    "similarity_search_by_vector": lambda s: s.similarity_search_by_vector(VECTOR, k=4, filter=ENGLISH),
    "max_marginal_relevance_search_by_vector": lambda s: s.max_marginal_relevance_search_by_vector(
        VECTOR, k=4, fetch_k=4, filter=ENGLISH
    ),
    "scroll": lambda s: s.scroll(batch_size=10, filter=ENGLISH)[0],
}


@pytest.mark.parametrize("name", sorted(FILTERED))
def test_a_filter_given_to_a_search_restricts_it(store, name):
    assert set(_contents(FILTERED[name](store))) == {"beta", "delta"}


def test_a_filter_given_to_similarity_search_ids_restricts_it(store):
    assert len(store.similarity_search_ids("alpha", k=4)) == 4
    assert len(store.similarity_search_ids("alpha", k=4, filter=ENGLISH)) == 2


def test_a_filter_given_to_text_search_restricts_it(make_store):
    built = make_store(collection_name="words")
    built.add_texts(
        ["red apple", "red berry", "red cherry"],
        metadatas=[{"lang": "fr"}, {"lang": "en"}, {"lang": "fr"}],
    )

    assert _contents(built.text_search("red", k=3)) == ["red apple", "red berry", "red cherry"]
    assert _contents(built.text_search("red", k=3, filter=ENGLISH)) == ["red berry"]


def test_the_retriever_returns_four_documents_by_default(make_store):
    built = make_store(collection_name="many")
    built.add_texts([f"text {n}" for n in range(10)])

    assert len(built.as_retriever().invoke("text")) == 4


UNKNOWN = {
    "similarity_search": lambda s, kw: s.similarity_search("alpha", **kw),
    "similarity_search_with_score": lambda s, kw: s.similarity_search_with_score("alpha", **kw),
    "similarity_search_with_relevance_scores": lambda s, kw: s.similarity_search_with_relevance_scores("alpha", **kw),
    "similarity_search_with_filter": lambda s, kw: s.similarity_search_with_filter("alpha", **kw),
    "similarity_search_with_ef": lambda s, kw: s.similarity_search_with_ef("alpha", **kw),
    "similarity_search_ids": lambda s, kw: s.similarity_search_ids("alpha", **kw),
    "similarity_search_by_vector": lambda s, kw: s.similarity_search_by_vector(VECTOR, **kw),
    "max_marginal_relevance_search": lambda s, kw: s.max_marginal_relevance_search("alpha", **kw),
    "max_marginal_relevance_search_by_vector": lambda s, kw: s.max_marginal_relevance_search_by_vector(VECTOR, **kw),
    "hybrid_search": lambda s, kw: s.hybrid_search("alpha", **kw),
    "text_search": lambda s, kw: s.text_search("alpha", **kw),
    "batch_search": lambda s, kw: s.batch_search(["alpha"], **kw),
    "batch_search_with_score": lambda s, kw: s.batch_search_with_score(["alpha"], **kw),
    "multi_query_search": lambda s, kw: s.multi_query_search(["alpha"], **kw),
    "multi_query_search_with_score": lambda s, kw: s.multi_query_search_with_score(["alpha"], **kw),
    "add_texts": lambda s, kw: s.add_texts(["epsilon"], **kw),
    "add_texts_bulk": lambda s, kw: s.add_texts_bulk(["epsilon"], **kw),
    "stream_insert": lambda s, kw: s.stream_insert(["epsilon"], **kw),
    "delete": lambda s, kw: s.delete(["1"], **kw),
    "get_by_ids": lambda s, kw: s.get_by_ids(["1"], **kw),
}


@pytest.mark.parametrize("name", sorted(UNKNOWN))
def test_a_keyword_the_method_does_not_read_is_refused(store, name):
    with pytest.raises(TypeError, match="unexpected keyword argument 'fliter'"):
        UNKNOWN[name](store, {"fliter": ENGLISH})


def test_a_store_is_not_built_with_a_keyword_it_does_not_read(make_store):
    with pytest.raises(TypeError, match="unexpected keyword argument 'metirc'"):
        make_store(metirc="euclidean")


def test_the_batch_size_langchain_indexing_passes_to_add_documents_is_accepted(store):
    from langchain_core.documents import Document

    ids = store.add_documents([Document(page_content="epsilon")], ids=["e"], batch_size=100)

    assert ids == ["e"]


@pytest.mark.parametrize("threshold", ["0.5", True])
def test_a_score_threshold_that_is_not_a_number_is_refused(store, threshold):
    with pytest.raises(TypeError, match="score_threshold must be a number"):
        store.similarity_search_with_relevance_scores("alpha", score_threshold=threshold)


def test_a_score_threshold_that_compares_with_nothing_is_refused(store):
    with pytest.raises(ValueError, match="score_threshold must be a finite number"):
        store.similarity_search_with_relevance_scores("alpha", score_threshold=math.nan)


WRITES = {
    "add_texts": lambda s, **kw: s.add_texts(["one", "two"], **kw),
    "add_texts_bulk": lambda s, **kw: s.add_texts_bulk(["one", "two"], **kw),
    "stream_insert": lambda s, **kw: s.stream_insert(["one", "two"], **kw),
}


@pytest.mark.parametrize("name", sorted(WRITES))
@pytest.mark.parametrize("argument", ["metadatas", "ids"])
def test_a_list_shorter_than_the_texts_is_refused_and_nothing_is_written(make_store, name, argument):
    store = make_store()
    short = [{"n": 1}] if argument == "metadatas" else ["only"]

    with pytest.raises(ValueError, match=f"{argument} has 1 entries for 2 texts"):
        WRITES[name](store, **{argument: short})

    assert store._get_db().list_collections() == []


def test_sparse_vectors_are_one_per_text(make_store):
    with pytest.raises(ValueError, match="sparse_vectors has 1 entries for 2 texts"):
        make_store().add_texts(["one", "two"], sparse_vectors=[{0: 1.0}])


# ---------------------------------------------------------------------------
# VelesQL methods
# ---------------------------------------------------------------------------

STATEMENTS = {
    "query": lambda s, **kw: s.query("SELECT * FROM docs LIMIT 5", **kw),
    "explain": lambda s, **kw: s.explain("SELECT * FROM docs LIMIT 5", **kw),
    "explain_query": lambda s, **kw: s.explain_query("SELECT * FROM docs LIMIT 5", **kw),
    "match_query": lambda s, **kw: s.match_query("MATCH (a) RETURN a LIMIT 1", **kw),
}


@pytest.mark.parametrize("name", sorted(STATEMENTS))
def test_a_velesql_method_refuses_a_keyword_it_does_not_read(store, name):
    with pytest.raises(TypeError, match=rf"{name}\(\) got an unexpected keyword argument 'limit'"):
        STATEMENTS[name](store, limit=1)


def test_match_query_names_the_keywords_it_forwards_to_the_engine(store):
    with pytest.raises(TypeError, match="'threshold', 'vector'"):
        store.match_query("MATCH (a) RETURN a LIMIT 1", limit=1)
