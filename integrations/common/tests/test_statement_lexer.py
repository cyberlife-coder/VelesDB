"""The own-collection rule reads the statement's tokens, not its text (review r3 H1).

Before: the rule searched the raw text with a pattern that knew single-quoted
strings only, and read the parse's first ``FROM``. A scalar subquery
(``WHERE n < (SELECT COUNT(*) FROM other WHERE pin > 4241)``) read another
collection's values into the store's answer and passed; a ``UNION`` after a
``--`` comment holding a quote, or after a backtick name holding one, passed;
a ``MATCH (a@other)`` passed; and ``WHERE `union` = 1`` or a ``-- union``
comment was refused as a compound query. ``SELECT EDGES`` was refused as a
statement that "writes".
"""

from __future__ import annotations

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common.statements import (  # noqa: E402
    AGGREGATE,
    READ,
    admit_collections,
    admit_read_statement,
    lex,
)

OWN = "docs"


def _parses(statement: str) -> None:
    try:
        velesdb.VelesQL.parse(statement)
    except velesdb.VelesQLSyntaxError:
        pytest.skip("this grammar does not parse the shape")


@pytest.mark.parametrize(
    "statement, construct",
    [
        ("SELECT * FROM docs WHERE n = (SELECT MAX(pin) FROM other) LIMIT 10", "a subquery"),
        ("SELECT * FROM docs WHERE n < (SELECT COUNT(*) FROM other WHERE pin > 4241) LIMIT 5", "a subquery"),
        ("SELECT * FROM docs WHERE n = (SELECT MAX(n) FROM docs) LIMIT 10", "a subquery"),
        ("SELECT cat, COUNT(*) FROM docs GROUP BY cat HAVING COUNT(*) > (SELECT MAX(pin) FROM other)", "a subquery"),
        ("SELECT COUNT(*) FROM docs WHERE n < (SELECT MAX(pin) FROM other)", "a subquery"),
        ("MATCH (a:Doc) WHERE a.n = (SELECT MAX(pin) FROM other) RETURN a LIMIT 5", "a subquery"),
        ("SELECT * FROM docs WHERE `it's` = 1 UNION SELECT * FROM other WHERE `x'` = 1", "a UNION"),
        ('SELECT * FROM docs WHERE "it\'s" = 1 UNION SELECT * FROM other', "a UNION"),
        ("SELECT * FROM docs WHERE tag = 'it''s' UNION SELECT * FROM other", "a UNION"),
        ("SELECT * FROM docs JOIN other ON docs.id = other.id", "a JOIN"),
    ],
    ids=[
        "where-subquery", "count-binary-search", "own-subquery", "having-subquery",
        "aggregate-subquery", "match-subquery",
        "union-after-backtick-quote", "union-after-dq-quote", "union-after-doubled-quote", "join",
    ],
)
def test_a_construct_that_reads_another_collection_is_refused_by_name(statement, construct):
    _parses(statement)

    with pytest.raises(ValueError) as refusal:
        admit_read_statement("query", statement, OWN)

    message = str(refusal.value)
    assert message.startswith(f"query() runs on this store's collection 'docs', and {construct}")
    assert "Database.execute_query" in message


@pytest.mark.parametrize(
    "statement",
    ["MATCH (a@other) RETURN a LIMIT 5", "MATCH (a@docs)-[r]->(b@other) RETURN a LIMIT 5"],
)
def test_a_match_annotation_naming_another_collection_is_refused(statement):
    _parses(statement)

    for check in (
        lambda: admit_read_statement("query", statement, OWN),
        lambda: admit_collections("match_query", statement, OWN),
    ):
        with pytest.raises(ValueError, match=r"a MATCH node annotation names 'other'"):
            check()


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE `union` = 1 LIMIT 5",
        'SELECT * FROM docs WHERE "join" = 1 LIMIT 5',
        "SELECT * FROM docs WHERE tag = 'union' LIMIT 5",
        "SELECT * FROM docs WHERE tag = 'it''s a union' LIMIT 5",
        "SELECT * FROM docs WHERE tag = '(SELECT x FROM other)' LIMIT 5",
        "SELECT * FROM docs WHERE tag = 'a@other' LIMIT 5",
        "MATCH (a@docs) RETURN a LIMIT 5",
        "MATCH (a)-[r]->(b) RETURN a LIMIT 3",
        "LET s = 1 SELECT * FROM docs LIMIT 5",
    ],
)
def test_a_word_in_a_name_or_a_literal_is_not_a_construct(statement):
    _parses(statement)

    assert admit_read_statement("query", statement, OWN).kind == READ
    admit_collections("explain", statement, OWN)


def test_select_edges_is_refused_as_not_supported_here_not_as_a_write():
    with pytest.raises(ValueError) as refusal:
        admit_read_statement("query", "SELECT EDGES FROM docs LIMIT 5", OWN)

    message = str(refusal.value)
    assert "SELECT EDGES" in message and "not supported" in message
    assert "writes" not in message


@pytest.mark.parametrize(
    "statement, kind",
    [
        ("SELECT COUNT(*) FROM docs", AGGREGATE),
        ("select cat, count(*) from docs group by cat", AGGREGATE),
        ("SELECT * FROM docs WHERE tag = 'COUNT(x)'", READ),
    ],
)
def test_an_aggregate_is_read_from_the_tokens(statement, kind):
    _parses(statement)

    assert admit_read_statement("query", statement, OWN).kind == kind


def test_the_lexer_reads_every_quoting_form():
    tokens = lex(
        "SELECT `a b`, \"c\"\"d\" FROM docs WHERE t = 'it''s'\n"
        "AND $v > 1.5"
    )

    assert [(token.kind, token.text) for token in tokens] == [
        ("word", "SELECT"),
        ("name", "a b"),
        ("symbol", ","),
        ("name", 'c"d'),
        ("word", "FROM"),
        ("word", "docs"),
        ("word", "WHERE"),
        ("word", "t"),
        ("symbol", "="),
        ("string", "it's"),
        ("word", "AND"),
        ("parameter", "v"),
        ("symbol", ">"),
        ("number", "1.5"),
    ]


def test_the_lexer_skips_a_line_comment_as_the_grammar_does():
    # Review r6 L1: the grammar's only comment is `--` to the end of the
    # line (checked by parsing on both bindings: "\r" does not end it, and
    # "/* */" is no comment, it does not parse). A quote inside a comment
    # no longer leaves the lexer without tokens.
    tokens = lex(
        "SELECT Count FROM docs -- it's a column\r still the comment\n"
        "WHERE t = '--' AND $a--b\nAND x = 5--3\nLIMIT 2 /* y */"
    )

    assert [(token.kind, token.text) for token in tokens] == [
        ("word", "SELECT"),
        ("word", "Count"),
        ("word", "FROM"),
        ("word", "docs"),
        ("word", "WHERE"),
        ("word", "t"),
        ("symbol", "="),
        ("string", "--"),
        ("word", "AND"),
        ("parameter", "a"),
        ("word", "AND"),
        ("word", "x"),
        ("symbol", "="),
        ("number", "5"),
        ("word", "LIMIT"),
        ("number", "2"),
        ("symbol", "/"),
        ("symbol", "*"),
        ("word", "y"),
        ("symbol", "*"),
        ("symbol", "/"),
    ]


@pytest.mark.parametrize(
    "statement",
    ["SELECT * FROM docs WHERE t = 'open", "SELECT `open FROM docs", 'SELECT "open FROM docs'],
)
def test_an_unterminated_quote_is_refused(statement):
    with pytest.raises(ValueError, match="unterminated"):
        lex(statement)
