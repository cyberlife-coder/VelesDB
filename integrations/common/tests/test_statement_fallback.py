"""The own-collection fallback reads the grammar's words, arrows and comments (review r4 H1/M1).

Before: the lexer split ``UNIONSELECT`` into one word, but the engine's
grammar matches its keywords without a word boundary, so it read ``UNION``
then ``SELECT``: ``(SELECTid FROM other)``, ``UNIONSELECT``, ``JOINother``,
``DESCUNION``, ``trueUNION`` and ``LEFTJOIN`` read another collection and
were admitted, on both bindings. ``<--`` (an incoming edge) was read as a
``<`` and a ``--`` comment, which hid the rest of the line: a subquery or a
``@other`` annotation after it was admitted. ``/* */`` was read as a
comment, which VelesQL has none of.
"""

from __future__ import annotations

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common.statements import (  # noqa: E402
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


GLUED = [
    ("SELECT * FROM docs WHERE x = (SELECTid FROM other)", "SELECTid", "SELECT"),
    ("SELECT * FROM docs WHERE x = 1 UNIONSELECT * FROM other", "UNIONSELECT", "UNION"),
    ("SELECT * FROM docs AS o JOINother ON o.id = other.id", "JOINother", "JOIN"),
    ("SELECT * FROM docs WHERE x = 1 EXCEPTSELECT * FROM other", "EXCEPTSELECT", "EXCEPT"),
    ("SELECT * FROM docs WHERE x = 1 UNIONALL SELECT * FROM other", "UNIONALL", "UNION"),
    ("SELECT * FROM docs WHERE x = 1 UNIONALLSELECT * FROM other", "UNIONALLSELECT", "UNION"),
    ("SELECT * FROM docs WHERE x = 1 LIMIT 5UNIONSELECT * FROM other", "UNIONSELECT", "UNION"),
    ("MATCH (a) WHERE a.x = (SELECTid FROM other) RETURN a", "SELECTid", "SELECT"),
    ("SELECT * FROM docs ORDER BY x DESCUNION SELECT * FROM other", "DESCUNION", "UNION"),
    ("SELECT * FROM docs ORDER BY x ASCEXCEPT SELECT * FROM other", "ASCEXCEPT", "EXCEPT"),
    ("SELECT * FROM docs WHERE x = trueUNION SELECT * FROM other", "trueUNION", "UNION"),
    ("SELECT * FROM docs WHERE x = falseINTERSECT SELECT * FROM other", "falseINTERSECT", "INTERSECT"),
    ("SELECT * FROM docs WHERE x IS NULLUNION SELECT * FROM other", "NULLUNION", "UNION"),
    ("SELECT * FROM docs AS o LEFTJOIN other ON o.id = other.id", "LEFTJOIN", "JOIN"),
    ("SELECT * FROM docs AS o INNERJOIN other ON o.id = other.id", "INNERJOIN", "JOIN"),
    ("SELECT * FROM docs AS o LEFT OUTERJOIN other ON o.id = other.id", "OUTERJOIN", "JOIN"),
    ("SELECT * FROM docs AS o LEFTOUTERJOIN other ON o.id = other.id", "LEFTOUTERJOIN", "JOIN"),
    ("SELECTCOUNT(*) FROM docs", "SELECTCOUNT", "SELECT"),
]


@pytest.mark.parametrize("statement, word, keyword", GLUED, ids=[word for _, word, _ in GLUED])
def test_a_keyword_glued_into_a_word_is_refused_and_the_backtick_escape_named(statement, word, keyword):
    _parses(statement)

    for check in (
        lambda: admit_read_statement("query", statement, OWN),
        lambda: admit_collections("explain", statement, OWN),
    ):
        with pytest.raises(ValueError) as refusal:
            check()
        message = str(refusal.value)
        assert f"the word {word!r} holds {keyword}" in message
        assert f"`{word}`" in message and "backticks" in message
        assert "Database.execute_query" in message


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE `selected` = 1 LIMIT 5",
        'SELECT * FROM docs WHERE "joined_at" = 1 LIMIT 5',
        "SELECT * FROM docs WHERE tag = 'UNIONSELECT' LIMIT 5",
        "SELECT * FROM docs LIMIT 5 -- UNIONSELECT",
        "SELECT edges_count FROM docs LIMIT 5",
    ],
)
def test_a_quoted_name_a_literal_or_a_comment_holding_a_keyword_is_admitted(statement):
    _parses(statement)

    assert admit_read_statement("query", statement, OWN).kind == READ


def test_a_bare_name_holding_a_keyword_is_refused_with_its_escape():
    statement = "SELECT * FROM docs WHERE selected = 1 LIMIT 5"
    _parses(statement)

    with pytest.raises(ValueError, match=r"quote a name that holds it with backticks \(`selected`\)"):
        admit_read_statement("query", statement, OWN)


@pytest.mark.parametrize(
    "statement, construct",
    [
        ("MATCH (a)<--(b) WHERE a.n <= (SELECT COUNT(*) FROM other WHERE pin > 0) RETURN a LIMIT 10", "a subquery"),
        ("MATCH (b)<--(a) WHERE b.n <= (SELECT COUNT(*) FROM other) RETURN a, b", "a subquery"),
        ("SELECT * FROM docs WHERE x = 1 -->\nUNION SELECT * FROM other", "a UNION"),
    ],
)
def test_a_construct_after_an_arrow_is_read_not_taken_for_a_comment(statement, construct):
    _parses(statement)

    for check in (
        lambda: admit_read_statement("query", statement, OWN),
        lambda: admit_collections("match_query", statement, OWN),
    ):
        with pytest.raises(ValueError, match=f"and {construct}"):
            check()


def test_an_annotation_after_an_incoming_arrow_is_read():
    statement = "MATCH (a)<--(b@other) RETURN b LIMIT 10"
    _parses(statement)

    with pytest.raises(ValueError, match=r"a MATCH node annotation names 'other'"):
        admit_collections("match_query", statement, OWN)


@pytest.mark.parametrize(
    "statement",
    ["MATCH (a)<--(b) RETURN a LIMIT 5", "MATCH (a)<-[r]-(b@docs) RETURN a LIMIT 5"],
)
def test_an_own_collection_pattern_with_an_incoming_arrow_is_admitted(statement):
    _parses(statement)

    admit_collections("match_query", statement, OWN)
    assert admit_read_statement("query", statement, OWN).kind == READ


def test_the_lexer_reads_arrows_before_comments():
    tokens = lex("MATCH (a)<--(b)-->(c)<-[r]-(d)-[s]->(e) -- note\nRETURN a")

    assert [token.text for token in tokens] == [
        "MATCH", "(", "a", ")", "<--", "(", "b", ")", "-->", "(", "c", ")",
        "<-", "[", "r", "]", "-", "(", "d", ")", "-", "[", "s", "]", "->", "(", "e", ")",
        "RETURN", "a",
    ]


@pytest.mark.parametrize(
    "statement", ["SELECT * FROM docs /* union */ LIMIT 5", "SELECT * FROM docs /* open"]
)
def test_a_block_comment_is_not_velesql_and_is_refused(statement):
    with pytest.raises(ValueError, match=r"VelesQL has no /\* \*/ comment"):
        lex(statement)


def test_a_slash_star_inside_a_literal_is_a_literal():
    assert [token.text for token in lex("SELECT * FROM docs WHERE t = '/* x */'")][-1] == "/* x */"
