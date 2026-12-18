"""The engine's parse owns classification where the binding says.

The parser names ``COUNT(*)`` and a plain column ``Count`` alike
(``parsed.columns == ["Count"]``), so telling them apart takes more than
the parse's columns. No context-free lexer can do it: ``--`` is a comment
in one place and part of an edge arrow (``<--``) inside a graph pattern in
another. A binding whose ``ParsedStatement`` has ``is_aggregation()`` (a
method, like ``has_group_by()``: core's ``Query::is_aggregation``, the
WASM ``isAggregation`` getter) answers it, and then the statement is never
lexed to classify it. Without it, the lexer reads no comment: a statement
holding ``--`` outside a literal whose columns are named like an aggregate
is refused ("cannot be classified"), never guessed at, and the refusal
names the method that runs an aggregate and reads its answer:
``aggregate()``. ``Database.execute_query`` is never named for it.
"""

from __future__ import annotations

from typing import Any, Callable, List

import pytest

import velesdb

from velesdb_common import statements
from velesdb_common.statements import AGGREGATE, READ, SELECT_AND_MATCH, SELECT_ONLY, admit_read_statement, classify, lex

OWN = "docs"
#: Neither lexer reading tells what this is: `<--` is an arrow here, and a
#: `--` comment would swallow the literal's opening quote.
PATTERN = "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b) AND t = 'x\ny'"


class _Verdicts:
    """The binding's parse, with the engine's read list and aggregation verdict."""

    def __init__(self, parsed: Any, reads: List[str], aggregation: Callable[[], Any]) -> None:
        self._parsed = parsed
        self._reads = reads
        self._aggregation = aggregation

    def __getattr__(self, name: str) -> Any:
        return getattr(self._parsed, name)

    def read_collections(self) -> List[str]:
        return list(self._reads)

    def is_aggregation(self) -> Any:
        return self._aggregation()


@pytest.fixture
def engine_says(monkeypatch):
    """Make the binding's parse answer ``is_aggregation()`` with ``aggregation()``."""
    real = statements._parse

    def saying(aggregation: Callable[[], Any]) -> None:
        monkeypatch.setattr(statements, "_parse", lambda query_str: _Verdicts(real(query_str), [OWN], aggregation))

    return saying


def _never_lexed(query_str: str) -> Any:
    raise AssertionError(f"the statement was lexed: {query_str!r}")


def test_the_engine_verdict_classifies_a_pattern_without_lexing(engine_says, monkeypatch):
    monkeypatch.setattr(statements, "lex", _never_lexed)
    engine_says(lambda: True)

    assert classify(PATTERN).kind == AGGREGATE
    assert admit_read_statement("aggregate", PATTERN, OWN, runs=SELECT_ONLY).kind == AGGREGATE


@pytest.mark.parametrize(
    "statement, verdict, kind",
    [
        ("SELECT Count FROM docs -- it's a column", False, READ),
        ("SELECT COUNT(*) FROM docs -- it's", True, AGGREGATE),
        ("SELECT Count FROM docs", True, AGGREGATE),
        ("SELECT COUNT(*) FROM docs", False, READ),
    ],
    ids=["column-comment", "call-comment", "verdict-over-column", "verdict-over-call"],
)
def test_the_engine_verdict_is_the_one_classification(engine_says, monkeypatch, statement, verdict, kind):
    monkeypatch.setattr(statements, "lex", _never_lexed)
    engine_says(lambda: verdict)

    assert classify(statement).kind == kind
    assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == kind


def _boom() -> Any:
    raise RuntimeError("engine boom")


@pytest.mark.parametrize(
    "answer, problem",
    [
        (_boom, "is_aggregation() raised RuntimeError: engine boom"),
        (lambda: 1, "is_aggregation() answered 1, not True or False"),
        (lambda: None, "is_aggregation() answered None, not True or False"),
        (lambda: "yes", "is_aggregation() answered 'yes', not True or False"),
    ],
    ids=["raises", "int", "none", "str"],
)
def test_an_engine_verdict_that_is_not_a_bool_is_refused_by_name(engine_says, answer, problem):
    engine_says(answer)

    for check in (lambda: classify("SELECT * FROM docs"), lambda: admit_read_statement("query", "SELECT * FROM docs", OWN, runs=SELECT_AND_MATCH)):
        with pytest.raises(ValueError) as refusal:
            check()
        message = str(refusal.value)
        assert f"velesdb's ParsedStatement.{problem}, so the statement cannot be classified" in message
        assert "is_aggregation() answers True or False" in message
        assert "Database.execute_query" not in message


class _Wrapped:
    def __init__(self, parsed: Any) -> None:
        self._parsed = parsed

    def __getattr__(self, name: str) -> Any:
        return getattr(self._parsed, name)


class _AsProperty(_Wrapped):
    @property
    def is_aggregation(self) -> bool:
        return False


class _AsValue(_Wrapped):
    def __init__(self, parsed: Any) -> None:
        super().__init__(parsed)
        self.is_aggregation = False


@pytest.mark.parametrize(
    "double, problem",
    [(_AsProperty, "is_aggregation is an attribute, not a method"), (_AsValue, "is_aggregation is a bool, not a method")],
    ids=["property", "value"],
)
def test_a_is_aggregation_that_is_not_a_method_is_refused_by_name(monkeypatch, double, problem):
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: double(real(query_str)))

    with pytest.raises(ValueError, match=f"ParsedStatement.{problem}, so the statement cannot be classified"):
        classify("SELECT * FROM docs")


def _without_verdict() -> None:
    parsed = velesdb.VelesQL.parse("SELECT * FROM docs")
    if callable(getattr(parsed, "is_aggregation", None)):
        pytest.skip("this binding classifies a statement itself")


@pytest.mark.parametrize(
    "statement",
    ["SELECT Count FROM docs -- it's a column", "SELECT COUNT(*) FROM docs -- it's", PATTERN],
    ids=["column-comment", "call-comment", "pattern"],
)
def test_without_the_engine_verdict_a_comment_or_arrow_is_never_lexed_to_classify(statement):
    _without_verdict()

    with pytest.raises(ValueError) as refusal:
        classify(statement)
    message = str(refusal.value)
    assert "'Count'" in message and "cannot be classified" in message
    change = "write the edge arrow '<--' as '<-[]-'" if statement == PATTERN else "write it without the '--' comment"
    assert message.endswith(f": {change}"), message
    assert "Database.execute_query" not in message


def test_without_the_engine_verdict_a_statement_that_needs_no_lexing_is_classified():
    _without_verdict()

    assert classify("SELECT * FROM docs LIMIT 5 -- don't").kind == READ
    assert classify("MATCH (a)<--(b) RETURN a LIMIT 5").kind == READ
    assert classify("SELECT cat, COUNT(*) FROM docs GROUP BY cat -- don't").kind == AGGREGATE


@pytest.mark.parametrize(
    "text, mark, offset",
    [("MATCH (a)<--(b) RETURN a", "--", 10), ("SELECT * FROM docs -- it's", "--", 19), ("SELECT 1 /* x */", "/*", 9)],
    ids=["arrow", "comment", "block"],
)
def test_the_lexer_reads_no_comment(text, mark, offset):
    with pytest.raises(ValueError) as refusal:
        lex(text)

    assert f"holds {mark!r} at offset {offset}" in str(refusal.value)


def test_the_bindings_is_aggregation_is_a_method_answering_a_bool():
    """The shape the seam reads, pinned against the installed binding when it has one."""
    parsed = velesdb.VelesQL.parse("SELECT COUNT(*) FROM docs")
    if not hasattr(parsed, "is_aggregation"):
        pytest.skip("this velesdb's ParsedStatement has no is_aggregation() yet")
    import inspect

    assert not inspect.isdatadescriptor(inspect.getattr_static(parsed, "is_aggregation"))
    for statement, verdict in (
        ("SELECT COUNT(*) FROM docs", True),
        ("SELECT cat FROM docs GROUP BY cat", True),
        ("SELECT Count FROM docs", False),
        ("SELECT * FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5", False),
        ("MATCH (a) RETURN a LIMIT 5", False),
    ):
        answer = velesdb.VelesQL.parse(statement).is_aggregation()
        assert answer is verdict, statement
