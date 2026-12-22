"""Every numeric argument of the graph retrievers is read by the common validators.

Before (review r3 M2): the store's search methods read their numbers through
``velesdb_common.numeric``, and the CHANGELOG said every numeric argument
was. ``GraphRetriever`` let pydantic coerce first — ``seed_k=True`` became
``1``, ``seed_k=2.0`` became ``2``, ``score_threshold=True`` became ``1.0``
and ``NaN`` was kept — and read ``timeout_ms`` not at all (``-5`` reached
the HTTP client). The memories compared ``top_k < 1`` (``True`` and ``1.5``
passed), and read ``k``, ``window``, ``confidence`` and ``min_confidence``
not at all.
"""

from __future__ import annotations

import math

import pytest


NOT_AN_INTEGER = [True, 2.0, "2"]
NOT_A_COUNT = [0, -1]
NOT_A_FRACTION = [True, math.nan, math.inf, -0.1, 1.5, "0.5"]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["alpha", "beta"], ids=["1", "2"])
    built.client.create_graph_collection("g")
    return built


def _graph(store, **kwargs):
    from langchain_velesdb import GraphRetriever

    return GraphRetriever(vector_store=store, graph_collection_name="g", **kwargs)


def _rest(store, **kwargs):
    from langchain_velesdb import GraphRetriever

    return GraphRetriever(vector_store=store, mode="rest", **kwargs)


def _qa(store, **kwargs):
    from langchain_velesdb import GraphQARetriever

    return GraphQARetriever(vector_store=store, graph_collection_name="g", **kwargs)


GRAPH_CASES = [
    (name, build, value)
    for build in (_graph, _qa)
    for name in ("seed_k", "expand_k")
    for value in NOT_AN_INTEGER + NOT_A_COUNT
] + [
    ("max_depth", _graph, value) for value in NOT_AN_INTEGER + [-1, 2**32]
] + [
    ("score_threshold", build, value)
    for build in (_graph, _qa)
    for value in [True, math.nan, math.inf, 10**400, "0.5"]
] + [
    ("timeout_ms", _rest, value) for value in NOT_AN_INTEGER + [0, -5, 10**9]
]


@pytest.mark.parametrize("name, build, value", GRAPH_CASES)
def test_a_graph_retriever_refuses_a_number_that_is_not_one_at_construction(store, name, build, value):
    with pytest.raises((TypeError, ValueError)) as refusal:
        build(store, **{name: value})

    assert name in str(refusal.value)


@pytest.mark.parametrize(
    "name, build, value",
    [("seed_k", _graph, 2), ("max_depth", _graph, 0), ("score_threshold", _graph, 0.25),
     ("timeout_ms", _rest, 2500)],
)
def test_a_graph_retriever_keeps_a_number_that_is_one(store, name, build, value):
    assert getattr(build(store, **{name: value}), name) == value
