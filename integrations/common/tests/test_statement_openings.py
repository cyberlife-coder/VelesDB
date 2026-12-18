"""Every refusal of a read method opens with the method and the kinds it runs.

``query() runs SELECT and MATCH statements ...``: the caller reads first
which method refused and what it runs, then why. Refusals of another
collection, a ``--`` comment, a glued keyword, a statement that does not
parse or cannot be classified opened differently (``query() runs on this
store's collection``, the engine's bare message). A ``SELECT EDGES`` with
a trailing comment was refused for the comment, not for what it is. And a
statement the fallback cannot classify is run by ``aggregate()``, which
reads its answer, rather than refused by every method alike.
"""

from __future__ import annotations

from typing import Any, List

import pytest

from velesdb_common import statements
from velesdb_common.graph_ops_base import GraphOpsBase
from velesdb_common.statements import (
    AGGREGATE,
    MATCH_ONLY,
    SELECT_AND_MATCH,
    SELECT_ONLY,
    UNCLASSIFIED,
    admit_read_statement,
)

OWN = "docs"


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


METHODS = [
    ("query", SELECT_AND_MATCH, "query() runs SELECT and MATCH statements"),
    ("match_query", MATCH_ONLY, "match_query() runs MATCH statements"),
    ("aggregate", SELECT_ONLY, "aggregate() runs SELECT statements"),
]
#: Refused by every method: each statement, the read kind it is (``None``
#: for one that is not a read), and its reason where the method runs that kind.
REFUSED = [
    ("SELECT * FROM", None, "does not parse"),
    ("SELECT * FROM other LIMIT 5", "SELECT", "names 'other'"),
    ("SELECT * FROM docs WHERE x = 1 UNION SELECT * FROM docs", "SELECT", "a UNION may read"),
    ("SELECT * FROM docs WHERE x = (SELECTid FROM docs)", "SELECT", "holds SELECT"),
    ("MATCH (a@other) RETURN a LIMIT 5", "MATCH", "a MATCH node annotation names 'other'"),
    ("SELECT * FROM docs LIMIT 5 -- a note", "SELECT", "holds '--' at offset 27"),
    ("DELETE FROM docs WHERE id = 1", None, "this one writes"),
    ("SHOW COLLECTIONS", None, "is not a"),
    ("EXPLAIN SELECT * FROM docs", None, "this one is an EXPLAIN"),
    ("SELECT EDGES FROM docs -- every edge", None, "SELECT EDGES is not supported here"),
]


def _refusal(method: str, statement: str, runs, params=None, classifies=True) -> str:
    with pytest.raises(ValueError) as refused:
        admit_read_statement(method, statement, OWN, params, runs=runs, classifies=classifies)
    return str(refused.value)


@pytest.mark.parametrize("method, runs, opening", METHODS, ids=[method for method, _r, _o in METHODS])
@pytest.mark.parametrize("statement, kind, says", REFUSED, ids=[str(index) for index in range(len(REFUSED))])
def test_every_refusal_opens_with_the_method_and_its_kinds(method, runs, opening, statement, kind, says):
    message = _refusal(method, statement, runs)

    assert message.startswith(opening), message
    if kind is None or kind in runs:
        assert says in message, message
    else:
        assert f"this one is a {kind}" in message, message


@pytest.mark.parametrize("method, runs, opening", METHODS, ids=[method for method, _r, _o in METHODS])
def test_a_collection_parameter_is_refused_with_the_same_opening(method, runs, opening):
    statement = "MATCH (a) RETURN a LIMIT 5" if runs == MATCH_ONLY else "SELECT * FROM docs LIMIT 5"

    message = _refusal(method, statement, runs, {"_collection": "other"})

    assert message.startswith(f"{opening} on this store's collection 'docs'"), message


class _ListsOnly(_WithoutVerdicts):
    """A binding whose parse names the collections it reads, and no aggregation verdict."""

    def read_collections(self) -> List[str]:
        return [OWN]


@pytest.fixture
def lists_only(monkeypatch):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: _ListsOnly(real(query_str)))


def test_a_statement_that_cannot_be_classified_is_refused_with_the_method_that_runs_it(lists_only):
    message = _refusal("query", "SELECT Count FROM docs -- it's", SELECT_AND_MATCH)

    assert message.startswith("query() runs SELECT and MATCH statements, and the statement selects 'Count'")
    assert "run it through aggregate()" in message and "Database.execute_query" not in message


def test_a_method_that_needs_no_classification_admits_what_cannot_be_classified(lists_only):
    for method, runs in (("aggregate", SELECT_ONLY), ("explain", SELECT_AND_MATCH)):
        statement = admit_read_statement(method, "SELECT Count FROM docs -- it's", OWN, runs=runs, classifies=False)
        assert statement.kind == UNCLASSIFIED


def test_without_the_engine_list_the_comment_is_refused_before_classification():
    message = _refusal("aggregate", "SELECT Count FROM docs -- it's", SELECT_ONLY, classifies=False)

    assert "holds '--' at offset 23" in message


class _Store(GraphOpsBase):
    collection_name = OWN

    def __init__(self, rows: List[dict]) -> None:
        self.rows = rows
        self.asked: List[str] = []

    def _open_existing_collection(self):
        return self

    def query(self, statement, params):
        self.asked.append(statement)
        return self.rows


def test_aggregate_runs_what_cannot_be_classified_and_returns_an_aggregate_answer(lists_only):
    store = _Store([{"count": 4}])

    assert store.aggregate("SELECT COUNT(*) FROM docs -- every point") == [{"count": 4}]
    assert store.asked == ["SELECT COUNT(*) FROM docs -- every point"]


def test_aggregate_refuses_points_for_what_cannot_be_classified(lists_only):
    # The row both bindings return for ``SELECT Count FROM docs``: a point.
    store = _Store([{"node_id": 1, "id": 1, "score": 1.0, "payload": {"Count": 3}, "bindings": {"Count": 3}}])

    with pytest.raises(RuntimeError) as refused:
        store.aggregate("SELECT Count FROM docs -- a column")

    message = str(refused.value)
    assert "answered the statement with points" in message
    assert "does not aggregate through query()" in message and "release after 8.2.0" in message


def test_aggregate_refuses_points_with_the_runs_only_opening():
    store = _Store([])

    with pytest.raises(ValueError) as refused:
        store.aggregate("SELECT * FROM docs LIMIT 5")

    assert str(refused.value) == (
        "aggregate() runs SELECT statements that aggregate (COUNT, SUM, AVG, MIN, MAX "
        "or GROUP BY) only, and this one returns points: run it through query()"
    )
    assert store.asked == []


def test_aggregate_refuses_a_grouped_vector_search_as_points():
    with pytest.raises(ValueError, match="this one returns points"):
        _Store([]).aggregate("SELECT cat, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5", {"v": [1.0]})


def test_the_unclassified_kind_is_documented_as_a_kind():
    assert UNCLASSIFIED not in (AGGREGATE,)
    assert "UNCLASSIFIED" in statements.__all__
