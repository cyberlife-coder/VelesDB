"""One dispatch from search options to the engine call that honours them.

Both vector stores had their own. LlamaIndex's dropped ``search_quality`` as
soon as a filter was set and refused a sparse vector next to one; both
answered a failed dense+sparse search with the dense results, as if the
sparse vector had not been asked for.
"""

from __future__ import annotations

import pytest

from velesdb_common.search import resolve_search_quality, vector_search

VECTOR = [1.0, 0.1]
EVEN = {"condition": {"type": "eq", "field": "g", "value": 0}}


class Recording:
    """A collection that notes which engine method was called, with what."""

    def __init__(self, collection):
        self._collection = collection
        self.calls = []

    def __getattr__(self, name):
        method = getattr(self._collection, name)

        def call(*args, **kwargs):
            self.calls.append((name, kwargs))
            return method(*args, **kwargs)

        return call


def _points(sparse: bool):
    for key in range(1, 7):
        point = {"id": key, "vector": [1.0, key / 10], "payload": {"g": key % 2}}
        if sparse:
            point["sparse_vector"] = {4: float(key), 7: 1.0}
        yield point


@pytest.fixture(scope="module")
def database(tmp_path_factory):
    import velesdb

    built = velesdb.Database(str(tmp_path_factory.mktemp("search") / "db"))
    built.create_collection("dense", dimension=2, metric="cosine").upsert(list(_points(False)))
    built.create_collection("sparse", dimension=2, metric="cosine").upsert(list(_points(True)))
    return built


@pytest.fixture
def dense(database):
    return Recording(database.get_collection("dense"))


@pytest.fixture
def sparse(database):
    return Recording(database.get_collection("sparse"))


def _ids(results):
    return [result["id"] for result in results]


def test_a_plain_search_returns_the_metrics_own_scores(dense):
    results, fused = vector_search(dense, VECTOR, 3)

    assert (_ids(results), fused) == ([1, 2, 3], False)


def test_a_filter_is_applied(dense):
    results, fused = vector_search(dense, VECTOR, 6, metadata_filter=EVEN)

    assert (_ids(results), fused) == ([2, 4, 6], False)


def test_a_quality_is_applied(dense):
    results, _ = vector_search(dense, VECTOR, 2, search_quality="accurate")

    assert _ids(results) == [1, 2]
    assert dense.calls == [("search_with_quality", {"quality": "accurate", "top_k": 2})]


def test_a_quality_is_applied_next_to_a_filter(dense):
    results, _ = vector_search(dense, VECTOR, 6, metadata_filter=EVEN, search_quality="accurate")

    assert _ids(results) == [2, 4, 6]
    assert dense.calls == [
        (
            "search_with_quality_and_filter",
            {"top_k": 6, "filter": EVEN, "ef_search": None, "quality": "accurate"},
        )
    ]


@pytest.mark.parametrize("filter", [None, EVEN])
def test_an_ef_search_is_applied_with_or_without_a_filter(dense, filter):
    results, _ = vector_search(dense, VECTOR, 6, metadata_filter=filter, ef_search=64)

    assert _ids(results) == ([2, 4, 6] if filter else [1, 2, 3, 4, 5, 6])
    (name, kwargs), = dense.calls
    assert kwargs["ef_search"] == 64
    assert name == ("search_with_quality_and_filter" if filter else "search_with_ef")


def test_a_sparse_vector_fuses_the_two_rankings(sparse):
    results, fused = vector_search(sparse, VECTOR, 6, sparse_vector={4: 1.0})

    assert fused is True
    assert sorted(_ids(results)) == [1, 2, 3, 4, 5, 6]


def test_a_sparse_search_keeps_its_filter(sparse):
    results, fused = vector_search(sparse, VECTOR, 6, sparse_vector={4: 1.0}, metadata_filter=EVEN)

    assert fused is True
    assert sorted(_ids(results)) == [2, 4, 6]


def test_a_sparse_search_on_a_collection_without_a_sparse_index_raises(dense):
    with pytest.raises(ValueError, match="Sparse index"):
        vector_search(dense, VECTOR, 3, sparse_vector={4: 1.0})


def test_a_sparse_search_in_an_index_that_does_not_exist_raises(sparse):
    with pytest.raises(ValueError, match="Sparse index 'nope' not found"):
        vector_search(sparse, VECTOR, 3, sparse_vector={4: 1.0}, sparse_index_name="nope")


@pytest.mark.parametrize("option", [{"search_quality": "fast"}, {"ef_search": 64}])
def test_a_quality_next_to_a_sparse_vector_is_refused(sparse, option):
    with pytest.raises(ValueError, match="sparse_vector"):
        vector_search(sparse, VECTOR, 3, sparse_vector={4: 1.0}, **option)

    assert sparse.calls == []


def test_a_sparse_index_name_without_a_sparse_vector_is_refused(sparse):
    with pytest.raises(ValueError, match="sparse_index_name"):
        vector_search(sparse, VECTOR, 3, sparse_index_name="bge")

    assert sparse.calls == []


class TestResolveSearchQuality:
    def test_the_call_overrides_the_stores_default(self):
        assert resolve_search_quality("fast", "accurate", None) == "fast"

    def test_the_default_applies_to_a_dense_search(self):
        assert resolve_search_quality(None, "accurate", None) == "accurate"

    def test_the_default_is_for_dense_searches_only(self):
        assert resolve_search_quality(None, "accurate", {4: 1.0}) is None

    def test_a_quality_asked_for_next_to_a_sparse_vector_is_kept_to_be_refused(self):
        assert resolve_search_quality("fast", None, {4: 1.0}) == "fast"

    def test_an_unknown_quality_is_refused(self):
        from velesdb_common.security import SecurityError

        with pytest.raises(SecurityError):
            resolve_search_quality("nonsense", None, None)
