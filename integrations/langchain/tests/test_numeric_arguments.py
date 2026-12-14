"""A numeric argument is read the same way by every method (review r2 L7).

Before: ``contains_text_search`` wrote ``k`` into the statement as given
(``LIMIT True``, ``LIMIT 1.5``: a VelesQL parse error that named nothing),
``similarity_search(k=True)`` returned one document, and a
``numpy.float32`` ``lambda_mult`` or ``score_threshold`` was "not a number".
"""

from __future__ import annotations

import pytest

np = pytest.importorskip("numpy")

from velesdb_common.security import SecurityError  # noqa: E402


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["a t", "b t", "c"], ids=["1", "2", "3"])
    return built


@pytest.mark.parametrize("k", [True, 1.5, 2.0, 0], ids=["bool", "fraction", "float", "zero"])
def test_contains_text_search_refuses_a_k_that_is_not_a_count(store, k):
    with pytest.raises(SecurityError, match="k must be"):
        store.contains_text_search("docs", "text", "t", k=k)


def test_contains_text_search_takes_a_numpy_count(store):
    assert len(store.contains_text_search("docs", "text", "t", k=np.int64(1))) == 1


def test_similarity_search_refuses_a_bool_k(store):
    with pytest.raises(SecurityError, match="k must be an integer, got bool"):
        store.similarity_search("a", k=True)


def test_a_numpy_lambda_mult_is_a_lambda_mult(store):
    plain = store.max_marginal_relevance_search("a", k=2, lambda_mult=0.5)

    assert store.max_marginal_relevance_search("a", k=2, lambda_mult=np.float32(0.5)) == plain


def test_a_numpy_score_threshold_is_a_threshold(store):
    plain = store.similarity_search_with_relevance_scores("a", k=3, score_threshold=0.0)

    assert store.similarity_search_with_relevance_scores(
        "a", k=3, score_threshold=np.float32(0.0)
    ) == plain


def test_a_bool_fusion_k_is_refused_by_name(store):
    with pytest.raises(TypeError, match="'k'"):
        store.multi_query_search_with_score(["a", "b"], k=2, fusion="rrf", fusion_params={"k": True})
