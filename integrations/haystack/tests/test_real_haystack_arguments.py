"""An argument the store accepts is honoured, or the call is refused.

Before: ``embedding_retrieval(filters=..., fusion=...)`` raised "fusion
cannot be combined with filters" — for ``filters={}`` too, which means no
filter — although the engine's fused search takes one; and a
``sparse_vectors`` list shorter than the documents left the last documents
without their sparse vector, a longer one was cut, both without a word.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402

GROUP_X = {"field": "meta.group", "operator": "==", "value": "x"}
FUSIONS = [
    ("rrf", None),
    ("weighted_rrf", {"weights": [1.0]}),
    ("average", None),
    ("maximum", None),
    ("weighted", None),
    ("relative_score", None),
]
WRITES = ["write_documents", "stream_insert", "write_documents_streaming"]
SPARSE = {4: 1.0}


def _documents():
    return [
        Document(id=key, content=key, embedding=embed(key), meta={"group": group})
        for key, group in (("a", "x"), ("b", "y"), ("c", "x"), ("d", "y"))
    ]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.write_documents(_documents())
    return built


def _ids(documents):
    return sorted(document.id for document in documents)


# ---------------------------------------------------------------------------
# fusion + filters
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("fusion, params", FUSIONS)
def test_a_fused_retrieval_honours_its_filters(store, fusion, params):
    found = store.embedding_retrieval(
        embed("a"), top_k=10, filters=GROUP_X, fusion=fusion, fusion_params=params
    )

    assert _ids(found) == ["a", "c"]


def test_a_fused_retrieval_selects_what_the_dense_one_selects(store):
    filters = {
        "operator": "OR",
        "conditions": [GROUP_X, {"field": "id", "operator": "==", "value": "b"}],
    }

    dense = store.embedding_retrieval(embed("a"), top_k=10, filters=filters)
    fused = store.embedding_retrieval(embed("a"), top_k=10, filters=filters, fusion="rrf")

    assert _ids(fused) == _ids(dense) == ["a", "b", "c"]


@pytest.mark.parametrize("no_filter", [None, {}])
def test_no_filter_means_no_filter_under_fusion(store, no_filter):
    found = store.embedding_retrieval(embed("a"), top_k=10, filters=no_filter, fusion="rrf")

    assert _ids(found) == ["a", "b", "c", "d"]


def test_a_filter_the_store_refuses_is_refused_under_fusion_too(store):
    unknown = {"field": "meta.group", "operator": "like", "value": "x%"}

    with pytest.raises(NotImplementedError, match="like"):
        store.embedding_retrieval(embed("a"), filters=unknown, fusion="rrf")


# ---------------------------------------------------------------------------
# sparse_vectors: one per document
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("method", WRITES)
@pytest.mark.parametrize("count", [1, 5])
def test_sparse_vectors_are_one_per_document(make_store, method, count):
    built = make_store()

    with pytest.raises(ValueError, match=r"sparse_vectors.*4"):
        getattr(built, method)(_documents(), sparse_vectors=[SPARSE] * count)

    assert built.count_documents() == 0


def test_one_sparse_vector_per_document_is_written(make_store):
    built = make_store()

    assert built.write_documents(_documents(), sparse_vectors=[SPARSE] * 4) == 4


# ---------------------------------------------------------------------------
# counts
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("batch_size", [0, -5])
def test_a_streaming_batch_size_that_holds_nothing_is_refused(make_store, batch_size):
    """Before: ``-5`` returned 1 and wrote nothing, ``0`` raised from ``range()``."""
    store = make_store()
    store.enable_streaming()
    document = Document(id="a", content="a", embedding=embed("a"))

    with pytest.raises(ValueError, match="batch_size must be at least 1"):
        store.write_documents_streaming([document], batch_size=batch_size)

    store.flush()
    assert store.count_documents() == 0


def test_a_negative_top_k_is_refused_by_name(store):
    """Before: the engine's ``OverflowError``."""
    with pytest.raises(ValueError, match="top_k must be at least 0, got -1"):
        store.embedding_retrieval(embed("a"), top_k=-1)


def test_top_k_zero_returns_nothing(store):
    assert store.embedding_retrieval(embed("a"), top_k=0) == []


# ---------------------------------------------------------------------------
# fusion_params
# ---------------------------------------------------------------------------


def test_fusion_params_without_a_fusion_are_refused(store):
    """Before: ignored, and a dense search ran (review L16)."""
    with pytest.raises(ValueError, match="fusion_params is read only with a fusion strategy"):
        store.embedding_retrieval(embed("a"), fusion_params={"k": 10})


@pytest.mark.parametrize(
    "fusion, params", [("rrf", {"dense_weight": 0.9}), ("weighted", {"bogus": 1})]
)
def test_a_fusion_key_the_strategy_does_not_read_is_refused(store, fusion, params):
    """Before: dropped, and the strategy built with its defaults."""
    key = next(iter(params))
    with pytest.raises(ValueError, match=f"fusion_params key '{key}'"):
        store.embedding_retrieval(embed("a"), fusion=fusion, fusion_params=params)
