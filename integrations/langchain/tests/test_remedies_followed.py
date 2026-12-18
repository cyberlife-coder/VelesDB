"""Every fallback refusal's remedy, applied as written, gives what the method promised.

Without the engine's list of the collections a statement reads (no released
``velesdb`` has it), the store refuses a ``--``, an edge arrow ``<--``, a
``UNION``, a ``JOIN`` and a subquery, and says what to do instead. Each
case here is refused, its remedy is applied literally (the edit it names,
the method it names, ``Database.execute_query`` where it names that), and
the result is checked: the answer the method promised, or the named
refusal of a wheel that answers aggregates with points (the published
8.2.0) — never points for an aggregate, never a parse error.

``Database.execute_query`` is named for a ``SELECT`` of points handed to
``query()`` only: it returns the same rows there, and it answers an
aggregate with points on 8.2.0 and refuses a ``MATCH`` without a target
collection.
"""

from __future__ import annotations

import re
from typing import Any, Callable, List, Tuple

import pytest

from velesdb_common.aggregates import is_aggregate_row

LIST = ", or use a velesdb whose ParsedStatement has read_collections()"
COUNT_A = "SELECT COUNT(*) FROM docs WHERE cat = 'a'"
COUNT_B = "SELECT COUNT(*) FROM docs WHERE cat = 'b'"
#: The edits a remedy names, as it names them, and the statement each gives.
EDITS: List[Tuple[str, Callable[[str], str]]] = [
    ("remove the '--' comment", lambda statement: re.sub(r"\s*--[^\n]*", "", statement)),
    ("write the edge arrow '<--' as '<-[]-'", lambda statement: statement.replace("<--", "<-[]-")),
    ("drop the JOIN (a store reads its own collection only)", lambda statement: re.sub(r" JOIN \w+ ON \S+ = \S+", "", statement)),
    ("pass the statement without EXPLAIN", lambda statement: re.sub(r"^EXPLAIN\s+", "", statement)),
    ("pass the statement it explains to explain()", lambda statement: re.sub(r"^EXPLAIN\s+", "", statement)),
]
SUBQUERY = re.compile(r"\((SELECT [^()]*(?:\([^()]*\)[^()]*)*)\)")


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(
        ["alpha", "beta", "gamma"],
        metadatas=[{"cat": "a", "pin": 1}, {"cat": "a", "pin": 2}, {"cat": "b", "pin": 3}],
        ids=["1", "2", "3"],
    )
    return built


def _call(store, method: str, statement: str) -> Any:
    if method == "execute_query":
        return store.client.execute_query(statement, None)
    return getattr(store, method)(statement)


def _calls(store, remedy: str, method: str, statement: str) -> List[Tuple[str, str]]:
    """The calls ``remedy`` asks for, read as written."""
    if remedy.startswith("run the statement through Database.execute_query"):
        return [("execute_query", statement)]
    remedy = remedy[: -len(LIST)] if remedy.endswith(LIST) else remedy
    each = re.match(r"run each SELECT of the (\w+) through (\w+)\(\) on its own$", remedy)
    if each:
        return [(each.group(2), part) for part in statement.split(f" {each.group(1)} ")]
    named = re.search(r"run it through (\w+)\(\)$", remedy)
    target = named.group(1) if named else method
    if remedy.startswith("replace the subquery with the value it selects"):
        return [_with_its_value(store, target, statement)]
    return [(target, _edited(remedy, statement, bool(named)))]


def _edited(remedy: str, statement: str, named: bool) -> str:
    """The statement with the edit ``remedy`` names made (none when it only names a method)."""
    edits = [edit for phrase, edit in EDITS if phrase in remedy]
    assert edits or named, f"no literal reading of the remedy {remedy!r}"
    return edits[0](statement) if edits else statement


def _with_its_value(store, method: str, statement: str) -> Tuple[str, str]:
    """The statement with its subquery replaced by the value it selects,
    read through ``aggregate()``; that read itself where this wheel refuses it."""
    inner = SUBQUERY.search(statement)
    try:
        value = next(iter(store.aggregate(inner.group(1))[0].values()))
    except RuntimeError:  # the value cannot be read on this wheel: that refusal is the answer
        return "aggregate", inner.group(1)
    return method, statement.replace(inner.group(0), repr(value))


def _follow(store, method: str, statement: str, steps: int = 3) -> List[Tuple[str, str, Any]]:
    """Call ``method``, follow each refusal's remedy, and return every final answer."""
    try:
        return [(method, statement, _call(store, method, statement))]
    except RuntimeError as exc:
        return [(method, statement, exc)]
    except ValueError as exc:
        message = str(exc)
    assert steps and "does not parse" not in message, message
    followed: List[Tuple[str, str, Any]] = []
    for next_method, next_statement in _calls(store, message.rsplit(": ", 1)[1], method, statement):
        followed += _follow(store, next_method, next_statement, steps - 1)
    return followed


def _refusal(store, method: str, statement: str) -> str:
    with pytest.raises(ValueError) as refused:
        _call(store, method, statement)
    return str(refused.value)


def _aggregates(followed, expected, answers_aggregates: bool) -> None:
    assert [method for method, _statement, _answer in followed] == ["aggregate"] * len(expected), followed
    for (_method, _statement, answer), rows in zip(followed, expected):
        if answers_aggregates:
            assert answer == rows if rows is not None else all(is_aggregate_row(row) for row in answer), answer
        else:
            assert isinstance(answer, RuntimeError) and "answered the aggregate statement" in str(answer), answer


AGGREGATES = [
    ("aggregate", f"{COUNT_A} -- note", [[{"count": 2}]]),
    ("aggregate", f"{COUNT_A} UNION {COUNT_B}", [[{"count": 2}], [{"count": 1}]]),
    ("aggregate", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)", [None]),
    ("aggregate", "SELECT COUNT(*) FROM docs WHERE pin < (SELECT MAX(pin) FROM docs)", [[{"count": 2}]]),
    ("query", f"{COUNT_A} -- note", [[{"count": 2}]]),
    ("query", f"{COUNT_A} UNION {COUNT_B}", [[{"count": 2}], [{"count": 1}]]),
    ("query", "SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id", [[{"count": 3}]]),
]


@pytest.mark.parametrize("method, statement, expected", AGGREGATES, ids=[str(index) for index in range(len(AGGREGATES))])
def test_an_aggregate_s_remedy_gives_its_values_never_points(store, answers_aggregates, method, statement, expected):
    message = _refusal(store, method, statement)
    assert "execute_query" not in message, message

    _aggregates(_follow(store, method, statement), expected, answers_aggregates)


PLANS = [
    ("explain", "SELECT * FROM docs WHERE cat = 'a' -- note", 1),
    ("explain", "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5", 1),
    ("explain", "MATCH (a)<--(b) RETURN a LIMIT 5", 1),
    ("explain_query", "SELECT * FROM docs UNION SELECT * FROM docs", 2),
    ("explain_query", "EXPLAIN SELECT * FROM docs", 1),
    ("explain_query", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)", 1),
]


@pytest.mark.parametrize("method, statement, plans", PLANS, ids=[str(index) for index in range(len(PLANS))])
def test_an_explain_remedy_gives_the_plan_through_the_same_method(store, method, statement, plans):
    message = _refusal(store, method, statement)
    assert "execute_query" not in message, message

    followed = _follow(store, method, statement)

    assert [step[0] for step in followed] == [method] * plans, followed
    assert all(isinstance(answer, dict) and "tree" in answer for _method, _statement, answer in followed), followed


MATCHES = [
    ("query", "MATCH (a)<--(b) RETURN a LIMIT 5"),
    ("query", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note"),
    ("match_query", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note"),
    ("match_query", "MATCH (a)<--(b) RETURN a LIMIT 5"),
]


@pytest.mark.parametrize("method, statement", MATCHES, ids=[str(index) for index in range(len(MATCHES))])
def test_a_match_s_remedy_runs_it_through_the_same_method(store, method, statement):
    message = _refusal(store, method, statement)
    assert "execute_query" not in message, message

    followed = _follow(store, method, statement)

    assert [(step[0], type(step[2])) for step in followed] == [(method, list)], followed


POINTS = [
    ("query", "SELECT * FROM docs WHERE cat = 'a' LIMIT 5 -- note", 2),
    ("query", "SELECT * FROM docs WHERE cat = 'a' UNION SELECT * FROM docs WHERE cat = 'b'", 3),
]


@pytest.mark.parametrize("method, statement, count", POINTS, ids=[str(index) for index in range(len(POINTS))])
def test_a_select_of_points_handed_to_the_engine_gets_the_rows_query_would_return(store, method, statement, count):
    followed = _follow(store, method, statement)

    assert [step[0] for step in followed] == ["execute_query"], followed
    rows = followed[0][2]
    expected = store._statement_collection().query(statement, None)
    assert sorted(row["id"] for row in rows) == sorted(row["id"] for row in expected) and len(rows) == count


def test_points_handed_to_aggregate_are_sent_to_query(store):
    followed = _follow(store, "aggregate", "SELECT Count FROM docs -- it's a column")

    assert [step[0] for step in followed] == ["query"], followed
    assert len(followed[0][2]) == 3
