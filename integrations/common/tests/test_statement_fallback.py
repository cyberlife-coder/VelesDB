"""The own-collection fallback: glued keywords (review r4 H1/M1) and comments (r5 H1).

Before r4: the lexer split ``UNIONSELECT`` into one word, but the engine's
grammar matches its keywords without a word boundary, so it read ``UNION``
then ``SELECT``: ``(SELECTid FROM other)``, ``UNIONSELECT``, ``JOINother``,
``DESCUNION``, ``trueUNION`` and ``LEFTJOIN`` read another collection and
were admitted, on both bindings.

Before r5: the lexer read ``-->`` and ``<--`` as edge arrows, but the grammar
reads ``-->`` as a comment everywhere (and ``--`` after ``<`` in a WHERE),
so ``--> '`` opened a literal for the lexer inside the engine's comment, and
the next line (a ``UNION``, a ``JOIN``, a subquery, an ``@other``) was hidden
from the check while the engine ran it: LangChain ``query()`` returned the
other collection's points. The fallback no longer reads comments: a ``--``
or ``/*`` outside a literal or a quoted name is refused before the statement
is lexed.
"""

from __future__ import annotations

from typing import Any

import pytest

import velesdb

from velesdb_common import statements  # noqa: E402
from velesdb_common.statements import (  # noqa: E402
    READ,
    SELECT_AND_MATCH,
    admit_collections,
    admit_read_statement,
)

OWN = "docs"


class _WithoutEngineList:
    """The binding's parse without ``read_collections()``: the fallback decides."""

    def __init__(self, parsed: Any, **fields: Any) -> None:
        self._parsed = parsed
        self._fields = fields

    def __getattr__(self, name: str) -> Any:
        if name == "read_collections":
            raise AttributeError(name)
        if name in self._fields:
            return self._fields[name]
        return getattr(self._parsed, name)


@pytest.fixture(autouse=True)
def fallback(monkeypatch):
    """Every test here runs the fallback, whatever the installed binding names."""
    real = statements._parse

    def parse(**fields: Any) -> None:
        monkeypatch.setattr(statements, "_parse", lambda query_str: _WithoutEngineList(real(query_str), **fields))

    parse()
    return parse


def _parses(statement: str) -> None:
    try:
        velesdb.VelesQL.parse(statement)
    except velesdb.VelesQLSyntaxError:
        pytest.skip("this grammar does not parse the shape")


GLUED = [
    ("SELECT * FROM docs WHERE x = (SELECTid FROM other)", "SELECTid", "SELECT", "put a space after SELECT (`SELECT id`)"),
    ("SELECT * FROM docs WHERE x = 1 UNIONSELECT * FROM other", "UNIONSELECT", "UNION", "put a space after UNION (`UNION SELECT`)"),
    ("SELECT * FROM docs AS o JOINother ON o.id = other.id", "JOINother", "JOIN", "put a space after JOIN (`JOIN other`)"),
    ("SELECT * FROM docs WHERE x = 1 EXCEPTSELECT * FROM other", "EXCEPTSELECT", "EXCEPT", "put a space after EXCEPT (`EXCEPT SELECT`)"),
    ("SELECT * FROM docs WHERE x = 1 UNIONALL SELECT * FROM other", "UNIONALL", "UNION", "put a space after UNION (`UNION ALL`)"),
    ("SELECT * FROM docs WHERE x = 1 UNIONALLSELECT * FROM other", "UNIONALLSELECT", "UNION", "put a space after UNION (`UNION ALLSELECT`)"),
    ("SELECT * FROM docs WHERE x = 1 LIMIT 5UNIONSELECT * FROM other", "UNIONSELECT", "UNION", "put a space after UNION (`UNION SELECT`)"),
    ("MATCH (a) WHERE a.x = (SELECTid FROM other) RETURN a", "SELECTid", "SELECT", "put a space after SELECT (`SELECT id`)"),
    ("SELECT * FROM docs ORDER BY x DESCUNION SELECT * FROM other", "DESCUNION", "UNION", "put a space before UNION (`DESC UNION`)"),
    ("SELECT * FROM docs ORDER BY x ASCEXCEPT SELECT * FROM other", "ASCEXCEPT", "EXCEPT", "put a space before EXCEPT (`ASC EXCEPT`)"),
    ("SELECT * FROM docs WHERE x = trueUNION SELECT * FROM other", "trueUNION", "UNION", "put a space before UNION (`true UNION`)"),
    ("SELECT * FROM docs WHERE x = falseINTERSECT SELECT * FROM other", "falseINTERSECT", "INTERSECT", "put a space before INTERSECT (`false INTERSECT`)"),
    ("SELECT * FROM docs WHERE x IS NULLUNION SELECT * FROM other", "NULLUNION", "UNION", "put a space before UNION (`NULL UNION`)"),
    ("SELECT * FROM docs AS o LEFTJOIN other ON o.id = other.id", "LEFTJOIN", "JOIN", "put a space before JOIN (`LEFT JOIN`)"),
    ("SELECT * FROM docs AS o INNERJOIN other ON o.id = other.id", "INNERJOIN", "JOIN", "put a space before JOIN (`INNER JOIN`)"),
    ("SELECT * FROM docs AS o LEFT OUTERJOIN other ON o.id = other.id", "OUTERJOIN", "JOIN", "put a space before JOIN (`OUTER JOIN`)"),
    ("SELECT * FROM docs AS o LEFTOUTERJOIN other ON o.id = other.id", "LEFTOUTERJOIN", "JOIN", "put a space before JOIN (`LEFTOUTER JOIN`)"),
    ("SELECTCOUNT(*) FROM docs", "SELECTCOUNT", "SELECT", "put a space after SELECT (`SELECT COUNT`)"),
]


@pytest.mark.parametrize("statement, word, keyword, change", GLUED, ids=[word for _, word, _, _ in GLUED])
def test_keywords_run_together_are_refused_and_the_space_named(statement, word, keyword, change):
    _parses(statement)

    # The space is the fix: never a backtick (it would make a name of a
    # keyword), and never the engine, whatever the method.
    for method, check in (
        ("query", lambda: admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH)),
        ("explain", lambda: admit_collections("explain", statement, OWN)),
    ):
        with pytest.raises(ValueError) as refusal:
            check()
        message = str(refusal.value)
        assert f"the word {word!r} holds {keyword}" in message
        retarget = " and run it through aggregate()" if method == "query" and "COUNT" in word else ""
        assert message.endswith(f": {change}{retarget}"), message
        assert "backticks" not in message and "execute_query" not in message, message


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE `selected` = 1 LIMIT 5",
        'SELECT * FROM docs WHERE "joined_at" = 1 LIMIT 5',
        "SELECT * FROM docs WHERE tag = 'UNIONSELECT' LIMIT 5",
        "SELECT edges_count FROM docs LIMIT 5",
    ],
)
def test_a_quoted_name_or_a_literal_holding_a_keyword_is_admitted(statement):
    _parses(statement)

    assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == READ


def test_a_bare_name_holding_a_keyword_is_refused_with_its_escape():
    statement = "SELECT * FROM docs WHERE selected = 1 LIMIT 5"
    _parses(statement)

    with pytest.raises(ValueError, match=r"quote it with backticks \(`selected`\)"):
        admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH)


# Review r5 M1 (probe p6): the message promised a backtick escape for every
# name, but the grammar has no quoted form for a label, a relationship type,
# a node alias, an @collection or a similarity() field: the quoted statement
# does not parse.
UNQUOTABLE = [
    ("MATCH (a:Selection) RETURN a LIMIT 5", "MATCH (a:`Selection`) RETURN a LIMIT 5", "label or relationship type 'Selection'"),
    ("MATCH (a)-[:JOINED]->(b) RETURN a, b LIMIT 5", "MATCH (a)-[:`JOINED`]->(b) RETURN a, b LIMIT 5", "label or relationship type 'JOINED'"),
    (
        "MATCH (selected)-[:KNOWS]->(b) RETURN selected LIMIT 5",
        "MATCH (`selected`)-[:KNOWS]->(b) RETURN `selected` LIMIT 5",
        "node alias 'selected'",
    ),
    (
        "SELECT * FROM docs WHERE similarity(selection_vec, $v) > 0.5 LIMIT 5",
        "SELECT * FROM docs WHERE similarity(`selection_vec`, $v) > 0.5 LIMIT 5",
        "similarity() field 'selection_vec'",
    ),
]


@pytest.mark.parametrize("statement, quoted, what", UNQUOTABLE, ids=[what.split()[-1] for _, _, what in UNQUOTABLE])
def test_a_name_with_no_quoted_form_is_sent_to_the_remedy_that_works(statement, quoted, what):
    _parses(statement)
    with pytest.raises(velesdb.VelesQLSyntaxError):
        velesdb.VelesQL.parse(quoted)

    # match_query()'s rows are not Database.execute_query's: it refuses a
    # MATCH without a target collection, so the remedy is the rename.
    message = _refusal(lambda: admit_collections("match_query", statement, OWN))

    assert message.endswith(f": rename the {what} so that it holds no VelesQL keyword (it has no quoted form)"), message
    assert "backticks" not in message and "execute_query" not in message, message


# Review r5 H1 (probes p1, p3, p7): each was admitted and ran the other
# collection's statement, or would have on a grammar that parses it.
HIDDEN = [
    "SELECT * FROM docs WHERE x = 1 --> '\nUNION SELECT * FROM other -- '",
    "SELECT * FROM docs WHERE x <-- '\n 5 UNION SELECT * FROM other -- '",
    "SELECT * FROM docs --> '\nJOIN other ON docs.id = other.id -- '",
    "SELECT * FROM docs AS d --> '\nJOIN other AS o ON d.id = o.id -- '",
    "SELECT * FROM docs WHERE y = --> '\n (SELECT COUNT(*) FROM other) -- '",
    "SELECT * FROM docs WHERE x < --> '\n(SELECT COUNT(*) FROM other) -- '",
    "SELECT * FROM docs WHERE x <--> '\n 5 UNION SELECT * FROM other -- '",
    "SELECT * FROM docs WHERE x = 1 --> '\n AND MATCH (c@other)-[]->(d) -- '",
    "SELECT * FROM docs WHERE x = 1 --> \"\nUNION SELECT * FROM other -- \"",
    "SELECT * FROM docs WHERE x = 1 --> `\nUNION SELECT * FROM other -- `",
    "SELECT * FROM docs WHERE x = 1 --> 'a'' \nUNION SELECT * FROM other -- '",
    "MATCH (a)-[r]->(b) WHERE a.x = 1 --> '\n AND MATCH (c@other) RETURN a -- '",
    "MATCH (a)<--- '\n-(b) WHERE b.x = (SELECT COUNT(*) FROM other) RETURN a -- '",
    "MATCH (a)<--- '\n-(b@other) RETURN a -- '",
    "MATCH (a) WHERE a.n <-- '\n 5 AND a.y = (SELECT COUNT(*) FROM other) RETURN a -- '",
    "MATCH (a)-[:R]->(b) --> '\n WHERE b.y = (SELECT COUNT(*) FROM other) RETURN a -- '",
]
#: Refused too: the fallback cannot tell these from the ones above. A mark
#: inside a literal or a quoted name is text (test_statement_literal_marks.py).
OVER_REFUSED = [
    ("SELECT * FROM docs LIMIT 5 -- a note", "--"),
    ("MATCH (a)<--(b) RETURN a LIMIT 5", "--"),
]


def _refusal(check) -> str:
    with pytest.raises(ValueError) as refusal:
        check()
    return str(refusal.value)


@pytest.mark.parametrize(
    "statement, mark",
    [(statement, "--") for statement in HIDDEN] + OVER_REFUSED,
    ids=[f"hidden-{index}" for index in range(len(HIDDEN))] + [f"over-{index}" for index in range(len(OVER_REFUSED))],
)
def test_a_dash_dash_outside_a_literal_is_refused_before_lexing(statement, mark):
    _parses(statement)

    for check in (
        lambda: admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH),
        lambda: admit_collections("match_query", statement, OWN),
    ):
        message = _refusal(check)
        assert message.startswith("query() runs SELECT and MATCH statements on this store's collection 'docs'") or (
            message.startswith("match_query() runs on this store's collection 'docs'")
        )
        assert f"the statement holds {mark!r} at offset {statement.index(mark)}" in message
        # Database.execute_query returns query()'s rows for a SELECT of points only.
        engine = message.startswith("query()") and statement.startswith("SELECT")
        assert ("Database.execute_query" in message) is engine and "read_collections()" not in message, message
        assert "unterminated" not in message


def test_a_join_the_parse_reports_is_refused_whatever_the_tokens_say(fallback):
    fallback(join_count=1, has_joins=lambda: True)

    message = _refusal(lambda: admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, runs=SELECT_AND_MATCH))

    assert "and a JOIN may read a collection" in message


def test_a_has_joins_alone_is_enough(fallback):
    fallback(join_count=0, has_joins=lambda: True)

    message = _refusal(lambda: admit_collections("explain", "SELECT * FROM docs LIMIT 5", OWN))

    assert "and a JOIN may read a collection" in message
