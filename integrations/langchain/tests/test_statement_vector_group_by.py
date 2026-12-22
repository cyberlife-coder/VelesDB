"""A ``GROUP BY`` on a vector search runs through ``query()`` and returns grouped points.

The engine reads ``SELECT ... WHERE vector NEAR $v GROUP BY cat`` as a
search whose scored points are grouped, one per group, not as an
aggregation (core's ``is_vector_group_by``). Before: ``query()`` took
every ``GROUP BY`` for an aggregate, refused the points the engine
returned and told the user to upgrade velesdb, on every binding.
"""

from __future__ import annotations

import pytest

from .conftest import HashEmbeddings

STATEMENTS = [
    "SELECT * FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    "SELECT cat, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["alpha", "beta", "gamma"], metadatas=[{"cat": "a"}, {"cat": "a"}, {"cat": "b"}], ids=["1", "2", "3"])
    return built


@pytest.mark.parametrize("statement", STATEMENTS, ids=["star", "count"])
def test_query_returns_one_document_per_group(store, statement):
    documents = store.query(statement, {"v": HashEmbeddings().embed_query("alpha")})

    assert sorted(doc.metadata["cat"] for doc in documents) == ["a", "b"]
    if "COUNT" in statement:
        assert sorted(doc.metadata["count"] for doc in documents) == [1, 2]
