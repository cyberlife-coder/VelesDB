"""A vector ``GROUP BY`` is a search, not an aggregation — as the engine says.

``GROUP BY`` over the results of a vector search (``NEAR``, ``NEAR_FUSED``,
``SPARSE_NEAR``, anywhere in the ``WHERE``) groups the search's scored
points, one per group: core's ``SelectStatement::is_vector_group_by``,
which ``is_aggregation_query`` excludes, on 8.2.0 and after. The fallback
took every ``GROUP BY`` for an aggregation, so ``query()`` refused the
grouped points the engine returned and told the user to upgrade velesdb.
It now applies the engine's exception with the binding's own predicates
(``has_vector_search()`` and ``group_by``, on every binding).
"""

from __future__ import annotations

from typing import Any

import pytest

import velesdb

from velesdb_common import statements
from velesdb_common.statements import AGGREGATE, READ, SELECT_AND_MATCH, classify, run_read_statement

OWN = "docs"
VECTOR = [1.0, 0.1, 0.0, 0.0]

GROUPED_SEARCHES = [
    "SELECT * FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    "SELECT cat, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    "SELECT * FROM docs WHERE (vector NEAR $v AND n > 0) GROUP BY cat LIMIT 5",
    "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $w] GROUP BY cat LIMIT 5",
    "SELECT * FROM docs WHERE vector SPARSE_NEAR $s GROUP BY cat LIMIT 5",
]
AGGREGATIONS = [
    "SELECT cat FROM docs GROUP BY cat",
    "SELECT cat, COUNT(*) FROM docs WHERE n > 0 GROUP BY cat",
    "SELECT COUNT(*) FROM docs WHERE vector NEAR $v LIMIT 5",
]


class _WithoutVerdicts:
    def __init__(self, parsed: Any) -> None:
        self._parsed = parsed

    def __getattr__(self, name: str) -> Any:
        if name in ("read_collections", "is_aggregation"):
            raise AttributeError(name)
        return getattr(self._parsed, name)


@pytest.fixture(autouse=True)
def fallback(monkeypatch):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: _WithoutVerdicts(real(query_str)))


@pytest.mark.parametrize("statement", GROUPED_SEARCHES, ids=range(len(GROUPED_SEARCHES)))
def test_a_group_by_over_a_vector_search_is_a_read(statement):
    assert classify(statement).kind == READ


@pytest.mark.parametrize("statement", AGGREGATIONS, ids=range(len(AGGREGATIONS)))
def test_a_group_by_without_a_vector_search_still_aggregates(statement):
    assert classify(statement).kind == AGGREGATE


@pytest.fixture
def collection(tmp_path):
    database = velesdb.Database(str(tmp_path))
    created = database.create_collection(OWN, dimension=4, metric="cosine")
    created.upsert(
        [
            {"id": index, "vector": [1.0, 0.1 * index, 0.0, 0.0], "payload": {"cat": "a" if index % 2 else "b"}}
            for index in range(1, 5)
        ]
    )
    return created


@pytest.mark.parametrize("statement", GROUPED_SEARCHES[:2], ids=["star", "count"])
def test_the_engine_answers_a_grouped_search_with_one_scored_point_per_group(collection, statement):
    kind, rows = run_read_statement(
        collection, OWN, statement, {"v": VECTOR}, method="query", runs=SELECT_AND_MATCH
    )

    assert kind == READ
    assert sorted(row["bindings"]["cat"] for row in rows) == ["a", "b"]
    assert all(isinstance(row["score"], float) for row in rows)
