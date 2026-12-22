"""A ``--`` or ``/*`` inside a literal or a quoted name is text, not a comment.

The grammar reads a ``'...'`` literal, a ``"..."`` name and a backticked
name whole, whatever they hold: ``WHERE t = 'a--b'`` compares with the
string ``a--b``, and ``SELECT "a--b"`` selects that column (verified by
parsing on both bindings, below). The fallback refused a ``--`` or ``/*``
wherever it stood, so it refused those statements too. It now reads the
quoting first: a mark is refused only outside a literal or a quoted name,
where it is a comment (or part of an edge arrow such as ``<--``, or, for
``/*``, a syntax error).
"""

from __future__ import annotations

from typing import Any

import pytest

import velesdb

from velesdb_common import statements
from velesdb_common.statements import (
    READ,
    SELECT_AND_MATCH,
    Token,
    admit_collections,
    admit_read_statement,
    classify,
    lex,
)

OWN = "docs"


class _WithoutVerdicts:
    """The binding's parse with neither engine verdict: the fallback decides."""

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


#: Each statement, and the text its literal or quoted name holds.
INSIDE = [
    ("SELECT * FROM docs WHERE t = 'a--b' LIMIT 5", Token("string", "a--b")),
    ("SELECT * FROM docs WHERE t = '/* x */' LIMIT 5", Token("string", "/* x */")),
    ("SELECT * FROM docs WHERE t = 'it''s -- x' LIMIT 5", Token("string", "it's -- x")),
    ('SELECT "a--b" FROM docs LIMIT 5', Token("name", "a--b")),
    ("SELECT * FROM docs WHERE `a/*b` = 1 LIMIT 5", Token("name", "a/*b")),
]


@pytest.mark.parametrize("statement, token", INSIDE, ids=[str(index) for index in range(len(INSIDE))])
def test_a_mark_inside_a_literal_or_a_quoted_name_is_text(statement, token):
    velesdb.VelesQL.parse(statement)  # the grammar reads it whole: no comment, no error

    assert token in lex(statement)
    assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == READ
    admit_collections("query", statement, OWN)


def test_the_grammar_reads_a_quoted_name_holding_a_mark_as_that_name():
    assert velesdb.VelesQL.parse('SELECT "a--b" FROM docs').columns == ["a--b"]
    assert velesdb.VelesQL.parse("SELECT `a/*b` FROM docs").columns == ["a/*b"]


def test_a_column_named_like_an_aggregate_beside_a_literal_holding_a_mark_is_classified():
    assert classify("SELECT Count FROM docs WHERE t = '--'").kind == READ


@pytest.mark.parametrize(
    "statement, offset",
    [
        ("SELECT * FROM docs LIMIT 5 -- a note", 27),
        ("SELECT * FROM docs WHERE t = 'a--b' -- a note", 36),
        ("SELECT * FROM docs WHERE x = 1 --> '\nUNION SELECT * FROM other -- '", 31),
        ("MATCH (a)<--(b) RETURN a LIMIT 5", 10),
    ],
    ids=["comment", "comment-after-literal", "comment-opening-a-quote", "arrow"],
)
def test_a_mark_outside_any_literal_is_still_refused_where_it_stands(statement, offset):
    with pytest.raises(ValueError) as lexed:
        lex(statement)
    with pytest.raises(ValueError) as admitted:
        admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH)

    assert f"holds '--' at offset {offset}" in str(lexed.value)
    assert f"holds '--' at offset {offset}" in str(admitted.value)
