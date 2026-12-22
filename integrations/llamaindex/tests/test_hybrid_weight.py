"""A hybrid weight outside 0..1 is refused, by both hybrid entry points.

``hybrid_query(vector_weight=...)`` and a ``HYBRID`` query's ``alpha`` are
the weight of the dense side of the fusion. No test pinned their range:
removing the check left the suite green.
"""

from __future__ import annotations

import pytest
from llama_index.core.vector_stores.types import VectorStoreQuery, VectorStoreQueryMode

from conftest import embed, text_node


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node("a", "the quick brown fox"), text_node("b", "a lazy dog")])
    return built


@pytest.mark.parametrize("weight", [1.5, -0.5])
def test_hybrid_query_refuses_a_weight_out_of_range(store, weight):
    with pytest.raises(ValueError, match="vector_weight"):
        store.hybrid_query("fox", embed("fox"), similarity_top_k=2, vector_weight=weight)


@pytest.mark.parametrize("alpha", [1.5, -0.5])
def test_a_hybrid_query_refuses_an_alpha_out_of_range(store, alpha):
    query = VectorStoreQuery(
        query_embedding=embed("fox"), query_str="fox", similarity_top_k=2,
        mode=VectorStoreQueryMode.HYBRID, alpha=alpha,
    )

    with pytest.raises(ValueError, match="vector_weight"):
        store.query(query)


@pytest.mark.parametrize("weight", [0.0, 1.0])
def test_the_bounds_are_accepted(store, weight):
    result = store.hybrid_query("fox", embed("fox"), similarity_top_k=2, vector_weight=weight)

    assert "a" in [node.node_id for node in result.nodes]
