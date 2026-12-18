"""Every fallback refusal's remedy of ``velesql()`` and ``match_query()``, applied as written.

The store refuses a ``--`` and an edge arrow ``<--`` without the engine's
list of the collections a statement reads, and says what to do instead.
Applied literally, the remedy gives what the method promised: an
aggregate's values through ``aggregate()`` (or the named refusal of a wheel
that answers aggregates with points, the published 8.2.0), the rows
``velesql()`` would return through ``Database.execute_query`` for a
``SELECT`` of points, a ``MATCH`` through ``match_query()`` — never points
for an aggregate, never a parse error.
"""

from __future__ import annotations

import re
from typing import Any, Tuple

import pytest
from conftest import text_node
from llama_index.core.vector_stores.types import VectorStoreQueryResult

LIST = ", or use a velesdb whose ParsedStatement has read_collections()"
EDITS = [
    ("remove the '--' comment", lambda statement: re.sub(r"\s*--[^\n]*", "", statement)),
    ("write the edge arrow '<--' as '<-[]-'", lambda statement: statement.replace("<--", "<-[]-")),
    ("pass the statement without EXPLAIN", lambda statement: re.sub(r"^EXPLAIN\s+", "", statement)),
]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node("1", "alpha", cat="a"), text_node("2", "beta", cat="a"), text_node("3", "gamma", cat="b")])
    return built


def _call(store, method: str, statement: str) -> Any:
    if method == "execute_query":
        return store._get_db().execute_query(statement, None)
    return getattr(store, method)(statement)


def _follow(store, method: str, statement: str, steps: int = 3) -> Tuple[str, Any]:
    """Call ``method`` and follow each refusal's remedy as written; the final call and answer."""
    try:
        return method, _call(store, method, statement)
    except RuntimeError as exc:
        return method, exc
    except ValueError as exc:
        message = str(exc)
    assert steps and "does not parse" not in message, message
    next_method, next_statement = _next_call(message.rsplit(": ", 1)[1], method, statement)
    return _follow(store, next_method, next_statement, steps - 1)


def _next_call(remedy: str, method: str, statement: str) -> Tuple[str, str]:
    """The call ``remedy`` asks for, read as written."""
    if remedy.startswith("run the statement through Database.execute_query"):
        return "execute_query", statement
    remedy = remedy[: -len(LIST)] if remedy.endswith(LIST) else remedy
    named = re.search(r"run it through (\w+)\(\)$", remedy)
    edits = [edit for phrase, edit in EDITS if phrase in remedy]
    assert edits or named, f"no literal reading of the remedy {remedy!r}"
    return (named.group(1) if named else method), (edits[0](statement) if edits else statement)


def _refusal(store, method: str, statement: str) -> str:
    with pytest.raises(ValueError) as refused:
        _call(store, method, statement)
    return str(refused.value)


@pytest.mark.parametrize(
    "method, statement",
    [("velesql", "SELECT COUNT(*) FROM docs -- every node"), ("aggregate", "SELECT COUNT(*) FROM docs -- every node")],
)
def test_an_aggregate_s_remedy_gives_its_values_never_points(store, answers_aggregates, method, statement):
    assert "execute_query" not in _refusal(store, method, statement)

    final, answer = _follow(store, method, statement, steps=1)  # the remedy names aggregate() itself

    assert final == "aggregate"
    if answers_aggregates:
        assert answer == [{"count": 3}]
    else:
        assert isinstance(answer, RuntimeError) and "answered the aggregate statement" in str(answer), answer


@pytest.mark.parametrize("statement", ["MATCH (a)<--(b) RETURN a LIMIT 5", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note"])
@pytest.mark.parametrize("method", ["velesql", "match_query"])
def test_a_match_s_remedy_runs_it_through_the_same_method(store, method, statement):
    assert "execute_query" not in _refusal(store, method, statement)

    final, answer = _follow(store, method, statement)

    assert final == method and isinstance(answer, VectorStoreQueryResult), answer


def test_a_select_of_points_handed_to_the_engine_gets_the_rows_velesql_would_return(store):
    statement = "SELECT * FROM docs WHERE cat = 'a' LIMIT 5 -- note"

    final, rows = _follow(store, "velesql", statement)

    assert final == "execute_query"
    expected = store._statement_collection().query(statement, None)
    assert sorted(row["id"] for row in rows) == sorted(row["id"] for row in expected) and len(rows) == 2


def test_an_explain_remedy_gives_the_plan(store):
    final, plan = _follow(store, "explain_query", "EXPLAIN SELECT * FROM docs")

    assert final == "explain_query" and "tree" in plan
