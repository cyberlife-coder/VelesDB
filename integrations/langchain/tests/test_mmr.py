"""Tests for MMR and by-vector search (langchain_velesdb.mmr).

Run with: pytest tests/test_mmr.py -v
"""

import shutil
import tempfile
from typing import List

import pytest

try:
    from langchain_velesdb import VelesDBVectorStore
    from langchain_velesdb.mmr import cosine_similarity, mmr_select
    from langchain_core.embeddings import Embeddings
except ImportError:
    pytest.skip("Dependencies not installed", allow_module_level=True)


# Two near-duplicate vectors plus one orthogonal vector, so relevance
# ranking and diversity ranking disagree in a controlled way.
_VECTORS = {
    "dup one": [1.0, 0.0, 0.0, 0.0],
    "dup two": [0.999, 0.045, 0.0, 0.0],
    "different": [0.0, 0.0, 1.0, 0.0],
    # Collinear with the query but far from it: the closest by angle, the
    # farthest by distance.
    "far collinear": [10.0, 0.0, 0.0, 0.0],
    "near": [1.0, 0.5, 0.0, 0.0],
}
_BASE_TEXTS = ["dup one", "dup two", "different"]
_QUERY_VECTOR = [1.0, 0.0, 0.0, 0.0]


class FixedEmbeddings(Embeddings):
    """Embeddings with a fixed text → vector mapping."""

    def embed_documents(self, texts: List[str]) -> List[List[float]]:
        return [_VECTORS[text] for text in texts]

    def embed_query(self, text: str) -> List[float]:
        return list(_QUERY_VECTOR)


@pytest.fixture
def temp_db_path():
    path = tempfile.mkdtemp(prefix="velesdb_langchain_mmr_")
    yield path
    shutil.rmtree(path, ignore_errors=True)


@pytest.fixture
def store(temp_db_path):
    vectorstore = VelesDBVectorStore(
        embedding=FixedEmbeddings(),
        path=temp_db_path,
        collection_name="mmr_test",
    )
    vectorstore.add_texts(
        _BASE_TEXTS, metadatas=[{"lang": "en"}, {"lang": "fr"}, {"lang": "en"}]
    )
    return vectorstore


class TestMMRSelect:
    """Unit tests for the pure MMR selection helpers."""

    def test_cosine_similarity_identical_and_orthogonal(self):
        assert cosine_similarity([1.0, 0.0], [1.0, 0.0]) == pytest.approx(1.0)
        assert cosine_similarity([1.0, 0.0], [0.0, 1.0]) == pytest.approx(0.0)
        assert cosine_similarity([0.0, 0.0], [1.0, 0.0]) == 0.0

    def test_lambda_one_is_pure_relevance(self):
        candidates = [_VECTORS["dup one"], _VECTORS["dup two"], _VECTORS["different"]]
        selected = mmr_select([0.9, 1.0, 0.1], candidates, k=2, lambda_mult=1.0)
        assert selected == [1, 0]

    def test_low_lambda_prefers_diversity(self):
        candidates = [_VECTORS["dup one"], _VECTORS["dup two"], _VECTORS["different"]]
        selected = mmr_select([1.0, 0.99, 0.0], candidates, k=2, lambda_mult=0.3)
        assert selected == [0, 2]

    def test_k_larger_than_candidates_returns_all(self):
        candidates = [_VECTORS["dup one"], _VECTORS["different"]]
        selected = mmr_select([1.0, 0.0], candidates, k=10, lambda_mult=0.5)
        assert sorted(selected) == [0, 1]

    def test_empty_inputs(self):
        assert mmr_select([], [], k=3) == []
        assert mmr_select([1.0], [[1.0, 0.0]], k=0) == []

    def test_one_relevance_per_candidate(self):
        with pytest.raises(ValueError, match="relevances has 1 entries for 2 candidates"):
            mmr_select([1.0], [[1.0, 0.0], [0.0, 1.0]], k=1)


class TestSimilaritySearchByVector:
    """E2E tests for similarity_search_by_vector against real VelesDB."""

    def test_returns_nearest_document(self, store):
        results = store.similarity_search_by_vector(_VECTORS["different"], k=1)
        assert len(results) == 1
        assert results[0].page_content == "different"

    def test_respects_k(self, store):
        results = store.similarity_search_by_vector(_QUERY_VECTOR, k=2)
        assert len(results) == 2
        assert results[0].page_content == "dup one"


class TestMaxMarginalRelevanceSearch:
    """E2E tests for MMR search against real VelesDB."""

    def test_low_lambda_returns_diverse_results(self, store):
        docs = store.max_marginal_relevance_search(
            "anything", k=2, fetch_k=3, lambda_mult=0.3
        )
        contents = [doc.page_content for doc in docs]
        assert contents[0] == "dup one"
        assert "different" in contents

    def test_high_lambda_returns_most_relevant(self, store):
        docs = store.max_marginal_relevance_search(
            "anything", k=2, fetch_k=3, lambda_mult=1.0
        )
        contents = [doc.page_content for doc in docs]
        assert contents == ["dup one", "dup two"]

    def test_by_vector_variant(self, store):
        docs = store.max_marginal_relevance_search_by_vector(
            _QUERY_VECTOR, k=2, fetch_k=3, lambda_mult=0.3
        )
        contents = [doc.page_content for doc in docs]
        assert contents[0] == "dup one"
        assert "different" in contents

    def test_as_retriever_mmr_search_type(self, store):
        retriever = store.as_retriever(
            search_type="mmr",
            search_kwargs={"k": 2, "fetch_k": 3, "lambda_mult": 0.3},
        )
        docs = retriever.invoke("anything")
        contents = [doc.page_content for doc in docs]
        assert len(docs) == 2
        assert contents[0] == "dup one"      # most relevant still ranked first
        assert "different" in contents       # diversity term selected => MMR (not similarity) ran


class TestRelevanceIsTheEngines:
    """The relevance half of MMR is the score the engine ranked with.

    It used to be recomputed as the cosine of the query and each candidate,
    whatever the collection's metric: on a Euclidean collection MMR ranked
    by angle, and ``lambda_mult=1`` — pure relevance — did not return the
    documents ``similarity_search`` returns.
    """

    @pytest.fixture
    def euclidean_store(self, temp_db_path):
        vectorstore = VelesDBVectorStore(
            embedding=FixedEmbeddings(),
            path=temp_db_path,
            collection_name="mmr_euclidean",
            metric="euclidean",
        )
        vectorstore.add_texts(["far collinear", "near", "different"])
        return vectorstore

    def test_pure_relevance_is_the_similarity_search(self, euclidean_store):
        nearest = [d.page_content for d in euclidean_store.similarity_search("q", k=2)]
        assert nearest == ["near", "different"]

        mmr = euclidean_store.max_marginal_relevance_search(
            "q", k=2, fetch_k=3, lambda_mult=1.0
        )

        assert [d.page_content for d in mmr] == nearest

    def test_by_vector_under_a_distance_metric(self, euclidean_store):
        mmr = euclidean_store.max_marginal_relevance_search_by_vector(
            _QUERY_VECTOR, k=1, fetch_k=3, lambda_mult=1.0
        )

        assert [d.page_content for d in mmr] == ["near"]


class TestMMRWithFilter:
    """``filter`` restricts the candidates MMR selects from."""

    ENGLISH = {"condition": {"type": "eq", "field": "lang", "value": "en"}}

    def test_only_matching_documents_are_selected(self, store):
        docs = store.max_marginal_relevance_search(
            "anything", k=3, fetch_k=3, lambda_mult=0.5, filter=self.ENGLISH
        )

        assert sorted(d.page_content for d in docs) == ["different", "dup one"]

    def test_by_vector_only_matching_documents_are_selected(self, store):
        docs = store.max_marginal_relevance_search_by_vector(
            _QUERY_VECTOR, k=3, fetch_k=3, lambda_mult=1.0, filter=self.ENGLISH
        )

        assert [d.page_content for d in docs] == ["dup one", "different"]

    def test_a_filter_that_matches_nothing_selects_nothing(self, store):
        nothing = {"condition": {"type": "eq", "field": "lang", "value": "de"}}

        assert store.max_marginal_relevance_search("anything", filter=nothing) == []


class TableEmbeddings(Embeddings):
    """Embeddings read from a table: the text is the key, ``q`` the query."""

    def __init__(self, table):
        self.table = table

    def embed_documents(self, texts: List[str]) -> List[List[float]]:
        return [list(self.table[text]) for text in texts]

    def embed_query(self, text: str) -> List[float]:
        return list(self.table["q"])


# The reviewer's data: vectors of norm 10, one an exact duplicate of another.
_DUPLICATE_TABLE = {
    name: [10.0 * x for x in vector]
    for name, vector in {
        "q": [1, 0, 0, 0],
        "d1": [1, 0, 0, 0],
        "d1dup": [1, 0, 0, 0],
        "d2": [0.9, 0.3, 0, 0],
        "d3": [0.8, 0, 0.5, 0],
        "d4": [0.7, 0.2, 0.2, 0.4],
    }.items()
}
_DUPLICATE_DOCS = ["d1", "d1dup", "d2", "d3", "d4"]

# Bit vectors for hamming: d1dup duplicates d1, which equals the query.
_BIT_TABLE = {
    "q": [1, 0, 0, 0, 0, 0],
    "d1": [1, 0, 0, 0, 0, 0],
    "d1dup": [1, 0, 0, 0, 0, 0],
    "d2": [1, 1, 0, 0, 0, 0],
    "d3": [0, 0, 1, 1, 0, 0],
}


def _random_table():
    import random

    rnd = random.Random(7)
    table = {
        f"t{i}": [rnd.gauss(0, 1) * (1 + i % 5) for _ in range(6)] for i in range(40)
    }
    table["q"] = [rnd.gauss(0, 1) for _ in range(6)]
    return table


def _store(path, metric, table, docs, name):
    store = VelesDBVectorStore(
        embedding=TableEmbeddings(table), path=path, collection_name=name, metric=metric,
    )
    store.add_texts(docs, ids=docs)
    return store


def _mmr(store, k, fetch_k, lambda_mult):
    return [
        d.page_content
        for d in store.max_marginal_relevance_search(
            "q", k=k, fetch_k=fetch_k, lambda_mult=lambda_mult
        )
    ]


class TestRedundancyIsOnTheRelevanceScale:
    """Relevance and redundancy are the same similarity: the metric's.

    The redundancy between two candidates was the cosine of their vectors
    while the relevance was the engine's score: a raw dot product, or
    ``1 / (1 + d)`` for a distance. On unnormalised data one term drowned
    the other, and ``lambda_mult`` balanced nothing: under ``dot`` the exact
    duplicate stayed in the top results at every lambda.
    """

    METRICS = ["cosine", "dot", "euclidean", "jaccard"]

    @pytest.mark.parametrize("metric", METRICS)
    def test_pure_relevance_is_the_similarity_search(self, temp_db_path, metric):
        store = _store(temp_db_path, metric, _DUPLICATE_TABLE, _DUPLICATE_DOCS, "dup")
        nearest = [d.page_content for d in store.similarity_search("q", k=3)]

        assert _mmr(store, 3, 5, 1.0) == nearest

    @pytest.mark.parametrize("metric", METRICS)
    def test_a_lower_lambda_drops_the_duplicate(self, temp_db_path, metric):
        store = _store(temp_db_path, metric, _DUPLICATE_TABLE, _DUPLICATE_DOCS, "dup")

        picked = _mmr(store, 3, 5, 0.3)

        assert picked[0] == "d1"
        assert "d1dup" not in picked, picked

    def test_hamming_drops_the_duplicate_too(self, temp_db_path):
        docs = ["d1", "d1dup", "d2", "d3"]
        store = _store(temp_db_path, "hamming", _BIT_TABLE, docs, "bits")
        nearest = [d.page_content for d in store.similarity_search("q", k=2)]

        assert _mmr(store, 2, 4, 1.0) == nearest
        assert "d1dup" not in _mmr(store, 2, 4, 0.3)

    @pytest.mark.parametrize("metric", ["cosine", "dot", "euclidean"])
    def test_lambda_changes_the_selection_on_unnormalised_data(self, temp_db_path, metric):
        table = _random_table()
        docs = [name for name in table if name != "q"]
        store = _store(temp_db_path, metric, table, docs, "random")
        nearest = [d.page_content for d in store.similarity_search("q", k=6)]

        lists = {lam: _mmr(store, 6, 25, lam) for lam in (1.0, 0.8, 0.5, 0.25)}

        assert lists[1.0] == nearest
        assert len({tuple(picked) for picked in lists.values()}) > 1, lists


class TestLambdaMultIsValidated:
    """``lambda_mult`` is a number in ``[0, 1]``; anything else is refused."""

    @pytest.mark.parametrize(
        "bad", [5, 1.5, -0.1, float("nan"), "x", None, True, [0.5]], ids=repr
    )
    def test_out_of_range_or_not_a_number(self, store, bad):
        with pytest.raises(ValueError, match="lambda_mult"):
            store.max_marginal_relevance_search("q", k=2, fetch_k=3, lambda_mult=bad)

    @pytest.mark.parametrize("bad", [2, "0.5"], ids=repr)
    def test_by_vector_and_helper_refuse_it_too(self, store, bad):
        with pytest.raises(ValueError, match="lambda_mult"):
            store.max_marginal_relevance_search_by_vector(
                _QUERY_VECTOR, k=2, fetch_k=3, lambda_mult=bad
            )
        with pytest.raises(ValueError, match="lambda_mult"):
            mmr_select([1.0], [[1.0, 0.0]], k=1, lambda_mult=bad)

    @pytest.mark.parametrize("edge", [0, 0.0, 1, 1.0])
    def test_the_bounds_are_accepted(self, store, edge):
        assert len(store.max_marginal_relevance_search("q", k=2, fetch_k=3, lambda_mult=edge)) == 2
