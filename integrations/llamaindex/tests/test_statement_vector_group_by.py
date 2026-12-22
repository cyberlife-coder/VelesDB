"""A ``GROUP BY`` on a vector search runs through ``velesql()`` and returns grouped nodes.

The engine reads ``SELECT ... WHERE vector NEAR $v GROUP BY cat`` as a
search whose scored points are grouped, one per group, not as an
aggregation (core's ``is_vector_group_by``). Before: ``velesql()`` took
every ``GROUP BY`` for an aggregate and refused it, naming
``aggregate()``, which then refused the points the engine returned.
"""

from __future__ import annotations

import pytest

from conftest import embed, text_node

STATEMENTS = [
    "SELECT * FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    "SELECT cat, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node(text, cat=cat) for text, cat in (("alpha", "a"), ("beta", "a"), ("gamma", "b"))])
    return built


@pytest.mark.parametrize("statement", STATEMENTS, ids=["star", "count"])
def test_velesql_returns_one_scored_node_per_group(store, statement):
    result = store.velesql(statement, {"v": embed("alpha")})

    assert sorted(node.metadata["cat"] for node in result.nodes) == ["a", "b"]
    assert len(result.similarities) == 2 and all(isinstance(score, float) for score in result.similarities)
