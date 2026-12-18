"""The engine's parse is the own-collection boundary when the binding has one.

A ``velesdb`` binding whose ``ParsedStatement`` has ``read_collections()``
names every collection a statement reads (``FROM``, ``JOIN``, subqueries in
any clause, compound branches, ``MATCH`` annotations). Then that list is the
one verdict: no lexer rule refuses what it admits, and nothing it names
past the store's collection is admitted. A binding without it (the
published 8.2.0 wheel) keeps the fail-closed fallback. The binding is
stood in for here by its own parse, with ``read_collections()`` added.
"""

from __future__ import annotations

from typing import Any, Callable, List

import pytest

import velesdb

from velesdb_common import statements  # noqa: E402
from velesdb_common.statements import (  # noqa: E402
    AGGREGATE,
    READ,
    SELECT_AND_MATCH,
    admit_collections,
    admit_read_statement,
    classify,
)

OWN = "docs"


class _EngineParse:
    """The binding's parse, with the engine's list of read collections."""

    def __init__(self, parsed: Any, reads: List[str]) -> None:
        self._parsed = parsed
        self._reads = reads

    def __getattr__(self, name: str) -> Any:
        return getattr(self._parsed, name)

    def read_collections(self) -> List[str]:
        return list(self._reads)


@pytest.fixture
def engine_reads(monkeypatch):
    """Make the binding's parse say which collections a statement reads."""
    real = statements._parse

    def reading(*reads: str) -> None:
        monkeypatch.setattr(statements, "_parse", lambda query_str: _EngineParse(real(query_str), list(reads)))

    return reading


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE selected = 1 LIMIT 5",
        "SELECT * FROM docs WHERE x = 1 UNION SELECT * FROM docs",
        "SELECT * FROM docs WHERE n = (SELECT MAX(n) FROM docs) LIMIT 5",
        "SELECT * FROM docs AS a JOIN docs AS b ON a.id = b.id",
    ],
    ids=["bare-keyword-word", "own-union", "own-subquery", "own-join"],
)
def test_what_the_engine_reads_as_the_own_collection_only_is_admitted(engine_reads, statement):
    engine_reads(OWN)

    assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == READ
    admit_collections("explain", statement, OWN)


@pytest.mark.parametrize(
    "statement",
    ["SELECT * FROM docs LIMIT 5", "MATCH (a) RETURN a LIMIT 5"],
)
def test_another_collection_the_engine_reads_is_refused_by_name(engine_reads, statement):
    engine_reads(OWN, "other")

    for check in (
        lambda: admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH),
        lambda: admit_collections("match_query", statement, OWN),
    ):
        with pytest.raises(ValueError) as refusal:
            check()
        assert "the statement, as the engine reads it, names 'other'" in str(refusal.value)


def test_a_statement_the_engine_reads_no_collection_from_is_admitted(engine_reads):
    engine_reads()

    admit_collections("match_query", "MATCH (a)-[r]->(b) RETURN a LIMIT 5", OWN)


def test_the_engine_verdict_leaves_the_kind_rules_and_the_parameter_rule(engine_reads):
    engine_reads(OWN)

    with pytest.raises(ValueError, match="SELECT EDGES"):
        admit_read_statement("query", "SELECT EDGES FROM docs LIMIT 5", OWN, runs=SELECT_AND_MATCH)
    with pytest.raises(ValueError, match="writes"):
        admit_read_statement("query", "DELETE FROM docs WHERE id = 1", OWN, runs=SELECT_AND_MATCH)
    with pytest.raises(ValueError, match="_collection"):
        admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, {"_collection": "other"}, runs=SELECT_AND_MATCH)


def test_a_binding_without_the_engine_list_keeps_the_fallback():
    parsed = velesdb.VelesQL.parse("SELECT * FROM docs LIMIT 5")
    if callable(getattr(parsed, "read_collections", None)):
        pytest.skip("this binding names the collections a statement reads")

    with pytest.raises(ValueError, match="the word 'selected' holds SELECT"):
        admit_read_statement("query", "SELECT * FROM docs WHERE selected = 1 LIMIT 5", OWN, runs=SELECT_AND_MATCH)


# Review r5 M2 (probe p5): the seam took whatever read_collections() gave.
# A str was read letter by letter, a None entry or an empty list admitted
# FROM other, and an exception or a property escaped unnamed.
class _Answering(_EngineParse):
    """The binding's parse, with ``read_collections()`` answering ``answer()``."""

    def __init__(self, parsed: Any, answer: Callable[[], Any]) -> None:
        super().__init__(parsed, [])
        self._answer = answer

    def read_collections(self) -> Any:
        return self._answer()


def _boom() -> Any:
    raise RuntimeError("engine boom")


SUBQUERY = "SELECT * FROM docs WHERE x = (SELECT COUNT(*) FROM other)"
BAD_ANSWERS = [
    (_boom, SUBQUERY, "read_collections() raised RuntimeError: engine boom"),
    (lambda: "docs", SUBQUERY, "read_collections() answered 'docs', not a list of collection names"),
    (lambda: None, SUBQUERY, "read_collections() answered None, not a list of collection names"),
    (lambda: {"docs"}, SUBQUERY, "read_collections() answered {'docs'}, not a list of collection names"),
    (lambda: [None], SUBQUERY, "read_collections() answered [None], and None is not a collection name"),
    (lambda: ["docs", None], SUBQUERY, "answered ['docs', None], and None is not a collection name"),
    (lambda: ["docs", ""], SUBQUERY, "answered ['docs', ''], and '' is not a collection name"),
    (lambda: [b"other"], SUBQUERY, "answered [b'other'], and b'other' is not a collection name"),
]


@pytest.mark.parametrize(
    "answer, statement, problem",
    BAD_ANSWERS,
    ids=["raises", "str", "none", "set", "none-entry", "none-after-own", "empty-name", "bytes"],
)
def test_an_engine_answer_that_is_not_a_list_of_names_is_refused_by_name(monkeypatch, answer, statement, problem):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: _Answering(real(query_str), answer))

    # Database.execute_query is named only where it returns the method's
    # rows, query() on a SELECT of points, and there it is the one change;
    # every other refusal names the reinstall alone.
    for check, engine in (
        (lambda: admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH), True),
        (lambda: admit_collections("match_query", statement, OWN), False),
        (lambda: statements.engine_read_collections(statements._parse(statement)), False),
    ):
        with pytest.raises(ValueError) as refusal:
            check()
        message = str(refusal.value)
        assert "velesdb's ParsedStatement." in message and problem in message
        one = "run the statement through Database.execute_query" if engine else "reinstall a velesdb whose read_collections() answers a list of names"
        assert message.endswith(f": {one}"), message
        assert ", or " not in message.rsplit(": ", 1)[1], message


@pytest.mark.parametrize("answer", [lambda: [], lambda: ("docs",)], ids=["empty", "own-tuple"])
def test_the_from_name_is_a_floor_under_the_engine_list(monkeypatch, answer):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: _Answering(real(query_str), answer))

    with pytest.raises(ValueError, match="the statement names 'other'"):
        admit_read_statement("query", "SELECT * FROM other LIMIT 5", OWN, runs=SELECT_AND_MATCH)
    assert admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, runs=SELECT_AND_MATCH).kind == READ


def test_an_engine_name_is_compared_as_written(engine_reads):
    engine_reads("DOCS")

    with pytest.raises(ValueError, match="as the engine reads it, names 'DOCS'"):
        admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, runs=SELECT_AND_MATCH)


class _AsProperty(_EngineParse):
    @property
    def read_collections(self) -> Any:  # type: ignore[override]
        return ["docs"]


class _AsRaisingProperty(_EngineParse):
    @property
    def read_collections(self) -> Any:  # type: ignore[override]
        raise KeyError("x")


class _AsValue(_EngineParse):
    def __init__(self, parsed: Any, reads: List[str]) -> None:
        super().__init__(parsed, reads)
        self.read_collections = ["docs"]  # type: ignore[method-assign,assignment]


@pytest.mark.parametrize(
    "double, problem",
    [
        (_AsProperty, "read_collections is an attribute, not a method"),
        (_AsRaisingProperty, "read_collections is an attribute, not a method"),
        (_AsValue, "read_collections is a list, not a method"),
    ],
    ids=["property", "raising-property", "value"],
)
def test_a_read_collections_that_is_not_a_method_is_refused_by_name(monkeypatch, double, problem):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: double(real(query_str), ["docs"]))

    with pytest.raises(ValueError) as refusal:
        admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, runs=SELECT_AND_MATCH)

    assert problem in str(refusal.value)


# Review r5 L1 (probe p5): with the engine's list present, the lexer still
# refused what the engine admitted: a quote in a comment was an
# "unterminated literal". The engine's list is the only own-collection
# verdict; a statement the lexer cannot read is classified from the parse.
# (How an aggregate is told from a read, comment or not, is
# test_statement_engine_aggregation.py: the engine's is_aggregation().)
ENGINE_ADMITS = [
    ("SELECT * FROM docs LIMIT 5 --> don't", READ),
    ("SELECT * FROM docs WHERE x <-- it's\n 5", READ),
    ("SELECT * FROM docs WHERE `a/*b` = 1 LIMIT 5", READ),
    ("SELECT * FROM docs WHERE t = 'a--b' LIMIT 5", READ),
    ("MATCH (a)<--(b) RETURN a LIMIT 5", READ),
    ("SELECT cat, COUNT(*) FROM docs GROUP BY cat -- don't", AGGREGATE),
]


@pytest.mark.parametrize("statement, kind", ENGINE_ADMITS, ids=[str(index) for index in range(len(ENGINE_ADMITS))])
def test_no_lexer_rule_refuses_what_the_engine_admits(engine_reads, statement, kind):
    try:
        velesdb.VelesQL.parse(statement)
    except velesdb.VelesQLSyntaxError:
        pytest.skip("this grammar does not parse the shape")
    engine_reads(OWN)

    assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == kind
    admit_collections("match_query", statement, OWN)


# Review r6 L1 / r7 L1: the parser names COUNT(*) and a plain column `Count`
# alike (`parsed.columns == ["Count"]`). Without the engine's verdict, a
# statement the lexer cannot read that selects such a column is refused.
def _unlexable(query_str: str) -> Any:
    raise ValueError("the statement has an unterminated literal at offset 0, so it cannot be checked")


def test_without_tokens_a_column_named_like_an_aggregate_is_refused(engine_reads, monkeypatch):
    monkeypatch.setattr(statements, "lex", _unlexable)
    engine_reads(OWN)

    for check in (lambda: classify("SELECT Count FROM docs"), lambda: admit_read_statement("query", "SELECT Count FROM docs", OWN, runs=SELECT_AND_MATCH)):
        with pytest.raises(ValueError) as refused:
            check()
        message = str(refused.value)
        assert "'Count'" in message and "cannot be classified" in message
        assert "write it without the '--' comment" in message and "through aggregate()" not in message
        assert "Database.execute_query" not in message
    assert classify("SELECT name FROM docs").kind == READ
