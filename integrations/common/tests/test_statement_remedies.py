"""A refusal's remedy names only a method that answers the statement alike.

``Database.execute_query`` answers an aggregate with points on velesdb
8.2.0, and runs a statement where ``explain()`` plans it, so a refusal of
``aggregate()``, ``explain()`` or ``explain_query()`` never sends the
statement there: its remedy is read off what was refused and says what to
change in the statement. ``query()`` and ``velesql()`` return the rows
``Database.execute_query`` returns for a ``SELECT`` of points, which they
may name there; for an aggregate or a ``MATCH`` they never do (it answers
an aggregate with points on 8.2.0, and refuses a ``MATCH`` without a
target collection).

``aggregate()`` classifies the statement before it runs it: where the
binding cannot tell an aggregate call from a column named like one, the
statement is refused by name, whatever the engine would have answered.
"""

from __future__ import annotations

from typing import Any, List

import pytest

from velesdb_common import statements
from velesdb_common.graph_ops_base import GraphOpsBase
from velesdb_common.statements import SELECT_AND_MATCH, SELECT_ONLY, admit_read_statement

OWN = "docs"


class _WithoutVerdicts:
    """The binding's parse without ``read_collections()`` or ``is_aggregation()``."""

    def __init__(self, parsed: Any) -> None:
        self._parsed = parsed

    def __getattr__(self, name: str) -> Any:
        if name in ("read_collections", "is_aggregation"):
            raise AttributeError(name)
        return getattr(self._parsed, name)


class _ListsOnly(_WithoutVerdicts):
    """A binding whose parse names the collections it reads, and no aggregation verdict."""

    def read_collections(self) -> List[str]:
        return [OWN]


def _parsed_as(monkeypatch, double) -> None:
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: double(real(query_str)))


@pytest.fixture
def fallback(monkeypatch):
    _parsed_as(monkeypatch, _WithoutVerdicts)


@pytest.fixture
def lists_only(monkeypatch):
    _parsed_as(monkeypatch, _ListsOnly)


#: What the fallback refuses in a SELECT, and the change its remedy names.
SELECT_CONSTRUCTS = [
    ("SELECT COUNT(*) FROM docs -- every point", "remove the '--' comment"),
    ("SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM docs", "run each SELECT of the UNION through {method}() on its own"),
    ("SELECT COUNT(*) FROM docs INTERSECT SELECT COUNT(*) FROM docs", "run each SELECT of the INTERSECT through {method}() on its own"),
    ("SELECT COUNT(*) FROM docs EXCEPT SELECT COUNT(*) FROM docs", "run each SELECT of the EXCEPT through {method}() on its own"),
    ("SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id", "drop the JOIN"),
    ("SELECT COUNT(*) FROM docs WHERE x = (SELECT MAX(x) FROM docs)", "replace the subquery with the value it selects"),
    ("SELECT COUNT(*) FROM docs WHERE selected = 1", "quote it with backticks (`selected`)"),
]
#: The methods whose answer ``Database.execute_query`` does not give.
DERIVED = [("aggregate", SELECT_ONLY), ("explain", SELECT_AND_MATCH), ("explain_query", SELECT_AND_MATCH)]


def _refusal(method: str, statement: str, runs) -> str:
    with pytest.raises(ValueError) as refused:
        admit_read_statement(method, statement, OWN, runs=runs, classifies=method != "explain")
    return str(refused.value)


@pytest.mark.parametrize("method, runs", DERIVED, ids=[method for method, _runs in DERIVED])
@pytest.mark.parametrize("statement, remedy", SELECT_CONSTRUCTS, ids=[str(index) for index in range(len(SELECT_CONSTRUCTS))])
def test_a_fallback_refusal_names_the_change_never_the_engine(fallback, method, runs, statement, remedy):
    message = _refusal(method, statement, runs)

    assert message.startswith(f"{method}() runs {' and '.join(runs)} statements"), message
    assert remedy.format(method=method) in message, message
    assert "execute_query" not in message, message


def test_a_name_without_a_quoted_form_is_renamed_for_explain(fallback):
    message = _refusal("explain", "MATCH (a:SELECTED) RETURN a LIMIT 5", SELECT_AND_MATCH)

    assert ": rename the label or relationship type 'SELECTED' so that it holds no VelesQL keyword" in message, message
    assert "execute_query" not in message, message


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


@pytest.mark.parametrize("rows", [[{"count": 4}], [{"node_id": 1, "payload": {"Count": 3}, "bindings": {}}], []])
def test_aggregate_never_runs_a_statement_it_cannot_classify(lists_only, rows):
    store = _Store(rows)

    with pytest.raises(ValueError) as refused:
        store.aggregate("SELECT Count FROM docs -- it's a column or a call")

    message = str(refused.value)
    assert message.startswith("aggregate() runs SELECT statements, and the statement selects 'Count'"), message
    assert "cannot be classified" in message and "write it without the '--' comment" in message, message
    assert "through aggregate()" not in message and "execute_query" not in message, message
    assert store.asked == []


def test_query_names_the_same_change_for_what_it_cannot_classify(lists_only):
    message = _refusal("query", "SELECT Count FROM docs -- it's", SELECT_AND_MATCH)

    assert "write it without the '--' comment" in message and "through aggregate()" not in message, message


def test_explain_query_refusals_name_explain_query():
    store = _Store([])

    with pytest.raises(ValueError) as refused:
        GraphOpsBase.explain_query(store, "DELETE FROM docs WHERE id = 1")

    assert str(refused.value).startswith("explain_query() runs SELECT and MATCH statements only"), refused.value
    assert store.asked == []


def test_aggregate_names_a_grouped_vector_search_and_the_method_that_runs_it():
    store = _Store([])

    with pytest.raises(ValueError) as refused:
        store.aggregate("SELECT cat, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5", {"v": [1.0]})

    assert str(refused.value) == (
        "aggregate() runs SELECT statements that aggregate (COUNT, SUM, AVG, MIN, MAX or GROUP BY) "
        "only, and a GROUP BY on a vector search is a grouped search, which returns points: "
        "run it through query()"
    )
    assert store.asked == []


def test_an_edge_arrow_in_a_match_is_rewritten_not_removed_for_explain(fallback):
    message = _refusal("explain", "MATCH (a)<--(b) RETURN a LIMIT 5", SELECT_AND_MATCH)

    assert "write the edge arrow '<--' as '<-[]-'" in message and "comment" not in message.rsplit(":", 1)[1], message


def test_a_comment_after_a_less_than_in_a_select_is_a_comment(fallback):
    message = _refusal("aggregate", "SELECT COUNT(*) FROM docs WHERE n <-- x\n5", SELECT_ONLY)

    assert "remove the '--' comment" in message, message


# The remedy owner is keyed by the method, the kind of the statement the
# change asks for, and what was refused: Database.execute_query is named
# only where it returns the method's rows (query() and velesql() on a SELECT
# of points). It answers an aggregate with points on velesdb 8.2.0 and
# refuses a MATCH without a target collection.
OWNED = [
    # (method, statement, the remedy it names)
    ("query", "SELECT COUNT(*) FROM docs WHERE cat = 'a' -- note", "remove the '--' comment and run it through aggregate()"),
    ("velesql", "SELECT COUNT(*) FROM docs -- x", "remove the '--' comment and run it through aggregate()"),
    ("query", "SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM docs", "run each SELECT of the UNION through aggregate() on its own"),
    ("query", "SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id", "drop the JOIN (a store reads its own collection only) and run it through aggregate()"),
    ("query", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)", "write the edge arrow '<--' as '<-[]-' and run it through aggregate()"),
    ("query", "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5", "write the edge arrow '<--' as '<-[]-'"),
    ("query", "MATCH (a)<--(b) RETURN a LIMIT 5", "write the edge arrow '<--' as '<-[]-'"),
    ("query", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note", "remove the '--' comment"),
    ("match_query", "MATCH (a)<--(b) RETURN a LIMIT 5", "write the edge arrow '<--' as '<-[]-'"),
    ("match_query", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note", "remove the '--' comment"),
    ("aggregate", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)", "write the edge arrow '<--' as '<-[]-'"),
    ("aggregate", "SELECT * FROM docs -- every point", "remove the '--' comment and run it through query()"),
    ("aggregate", "SELECT * FROM docs UNION SELECT * FROM docs", "run each SELECT of the UNION through query() on its own"),
    ("explain", "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5", "write the edge arrow '<--' as '<-[]-'"),
    ("explain_query", "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)", "write the edge arrow '<--' as '<-[]-'"),
]
RUNS = {"query": SELECT_AND_MATCH, "velesql": SELECT_AND_MATCH, "match_query": ("MATCH",), "aggregate": SELECT_ONLY}


@pytest.mark.parametrize("method, statement, remedy", OWNED, ids=[str(index) for index in range(len(OWNED))])
def test_a_refusal_names_the_change_for_the_kind_and_the_method_that_runs_it(fallback, method, statement, remedy):
    with pytest.raises(ValueError) as refused:
        admit_read_statement(
            method, statement, OWN, runs=RUNS.get(method, SELECT_AND_MATCH),
            selects_with="query", classifies=method not in ("explain", "explain_query"),
        )

    message = str(refused.value)
    assert message.endswith(f": {remedy}, or use a velesdb whose ParsedStatement has read_collections()"), message
    assert "execute_query" not in message, message


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE cat = 'a' LIMIT 5 -- note",
        "SELECT * FROM docs UNION SELECT * FROM docs",
        "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM docs)",
    ],
)
@pytest.mark.parametrize("method", ["query", "velesql"])
def test_a_select_of_points_may_be_sent_to_the_engine_which_returns_the_same_rows(fallback, method, statement):
    message = _refusal(method, statement, SELECT_AND_MATCH)

    assert message.endswith(f": {statements.ENGINE_REMEDY}"), message


@pytest.mark.parametrize(
    "statement, change",
    [
        ("MATCH (a:SELECTED) RETURN a LIMIT 5", "rename the label or relationship type 'SELECTED'"),
        ("SELECTCOUNT(*) FROM docs", "put a space after SELECT (`SELECT COUNT`) and run it through aggregate()"),
    ],
)
def test_a_glued_word_in_a_match_or_an_aggregate_never_names_the_engine(fallback, statement, change):
    message = _refusal("query", statement, SELECT_AND_MATCH)

    assert change in message.rsplit(": ", 1)[1], message
    assert "execute_query" not in message, message


def test_a_glued_word_in_an_aggregate_handed_to_query_names_aggregate(fallback):
    message = _refusal("query", "SELECT COUNT(*) FROM docs WHERE selected = 1", SELECT_AND_MATCH)

    assert "quote it with backticks (`selected`) and run it through aggregate(), or " in message, message


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE MATCH (a)-[]->(b) AND n <-- x\n5",
        "SELECT * FROM docs WHERE n <-- x\n5",
        "SELECT * FROM docs WHERE name = 'MATCH (a)' AND n <-- x\n5",
        "SELECT * FROM docs WHERE similarity(e, $v)<-- x\n0.5",
        "SELECT * FROM docs WHERE MATCH (a)-[]->(b) AND similarity(e, $v) < -- x\n0.5",
    ],
)
def test_a_less_than_before_a_comment_outside_a_node_pattern_is_a_comment(fallback, statement):
    message = _refusal("explain", statement, SELECT_AND_MATCH)

    assert "remove the '--' comment" in message and "edge arrow '<--' as" not in message, message


@pytest.mark.parametrize("method", ["explain", "explain_query"])
def test_an_explain_handed_to_an_explain_method_is_named_with_it(method):
    message = _refusal(method, "EXPLAIN SELECT * FROM docs", SELECT_AND_MATCH)

    assert message == (
        f"{method}() runs SELECT and MATCH statements only, and this one is an EXPLAIN: "
        f"{method}() adds the EXPLAIN itself, so pass the statement without EXPLAIN"
    )


class _Collection:
    def __init__(self) -> None:
        self.asked: List[str] = []

    def query(self, statement, params):
        self.asked.append(statement)
        return []


def test_an_unclassified_statement_is_never_run():
    collection = _Collection()
    unclassified = statements.Statement(kind=statements.UNCLASSIFIED, collection=OWN)

    with pytest.raises(ValueError) as refused:
        statements.run_admitted_statement(collection, unclassified, "SELECT Count FROM docs -- x", None, method="query")

    assert str(refused.value).startswith("query() runs a statement once it is classified, and this one is unclassified")
    assert collection.asked == []
