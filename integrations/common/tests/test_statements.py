"""What a VelesQL statement does is read from its parse, once, for every adapter.

Before: the adapters handed any statement to ``Collection.query``. A wheel
that does not refuse writes there ran ``DELETE``, ``UPDATE`` and
``DROP COLLECTION`` from a method documented as returning documents; a wheel
that answers an aggregate with points had its points returned as the
answer; and a ``FROM`` naming another collection read the store's own.
"""

from __future__ import annotations

import pytest

import velesdb

from velesdb_common.statements import (  # noqa: E402
    AGGREGATE,
    DDL,
    OTHER,
    READ,
    SELECT_AND_MATCH,
    WRITE,
    classify,
    run_read_statement,
)

KINDS = [
    ("SELECT * FROM docs LIMIT 3", READ, "docs"),
    ("SELECT * FROM docs WHERE vector NEAR $v LIMIT 3", READ, "docs"),
    ("MATCH (a)-[r]->(b) RETURN a LIMIT 2", READ, None),
    ("SELECT COUNT(*) FROM docs", AGGREGATE, "docs"),
    ("SELECT count(*) AS n FROM docs", AGGREGATE, "docs"),
    ("SELECT SUM(price), AVG(price) FROM docs", AGGREGATE, "docs"),
    ("SELECT MIN(price) FROM docs", AGGREGATE, "docs"),
    ("SELECT MAX (price) FROM docs", AGGREGATE, "docs"),
    ("SELECT cat FROM docs GROUP BY cat", AGGREGATE, "docs"),
    ("SELECT cat, COUNT(*) FROM docs GROUP BY cat", AGGREGATE, "docs"),
    ("INSERT INTO docs (id) VALUES (1)", WRITE, "docs"),
    ("UPDATE docs SET text = 'x' WHERE id = 2", WRITE, "docs"),
    ("DELETE FROM docs WHERE id = 1", WRITE, "docs"),
    ("DROP COLLECTION docs", DDL, "docs"),
    ("CREATE COLLECTION other (dimension = 4, metric = 'cosine')", DDL, "other"),
    ("TRUNCATE COLLECTION docs", DDL, "docs"),
    ("FLUSH", OTHER, None),
    ("SHOW COLLECTIONS", OTHER, None),
    ("EXPLAIN SELECT * FROM docs", OTHER, None),
    ('SELECT * FROM "my-docs" LIMIT 1', READ, "my-docs"),
    ("SELECT * FROM `my-docs` LIMIT 1", READ, "my-docs"),
]


@pytest.mark.parametrize("statement, kind, collection", KINDS)
def test_a_statement_is_classified_from_its_parse(statement, kind, collection):
    parsed = classify(statement)

    assert (parsed.kind, parsed.collection) == (kind, collection)


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT Count FROM docs",
        "SELECT Max, cat FROM docs",
        "SELECT * FROM docs WHERE note = 'COUNT(*) FROM docs'",
        "SELECT * FROM docs WHERE price > (SELECT AVG(price) FROM docs)",
    ],
)
def test_a_column_named_like_an_aggregate_is_not_one(statement):
    assert classify(statement).kind == READ


def test_a_statement_that_does_not_parse_is_a_value_error():
    with pytest.raises(ValueError, match="VelesQL"):
        classify("SELECT * FROM")


class _Collection:
    """Answers ``query`` with ``rows`` and records what it was asked."""

    def __init__(self, rows):
        self.rows = rows
        self.asked = []

    def query(self, statement, params):
        self.asked.append((statement, params))
        return self.rows


POINT = {"node_id": 1, "bindings": {}, "payload": {"text": "a"}, "score": 1.0}


def _run(collection, statement, params=None):
    return run_read_statement(
        collection, "docs", statement, params, method="query", runs=SELECT_AND_MATCH
    )


def test_a_read_statement_runs_and_returns_its_rows():
    collection = _Collection([POINT])

    kind, rows = _run(collection, "SELECT * FROM docs LIMIT 3", {"a": 1})

    assert (kind, rows) == (READ, [POINT])
    assert collection.asked == [("SELECT * FROM docs LIMIT 3", {"a": 1})]


@pytest.mark.parametrize(
    "statement, word",
    [
        ("DELETE FROM docs WHERE id = 1", "writes"),
        ("UPDATE docs SET text = 'x' WHERE id = 2", "writes"),
        ("INSERT INTO docs (id) VALUES (1)", "writes"),
        ("DROP COLLECTION docs", "changes the schema"),
        ("TRUNCATE COLLECTION docs", "changes the schema"),
        ("FLUSH", "is not a SELECT or a MATCH"),
        ("SHOW COLLECTIONS", "is not a SELECT or a MATCH"),
    ],
)
def test_a_statement_that_is_not_a_read_never_reaches_the_engine(statement, word):
    collection = _Collection([])

    with pytest.raises(ValueError) as refusal:
        _run(collection, statement)

    assert collection.asked == []
    message = str(refusal.value)
    assert message.startswith("query() runs SELECT and MATCH statements only")
    assert word in message
    assert "Database.execute_query" in message


def test_a_from_that_names_another_collection_is_refused():
    collection = _Collection([POINT])

    with pytest.raises(ValueError) as refusal:
        _run(collection, "SELECT * FROM other LIMIT 3")

    assert collection.asked == []
    assert str(refusal.value) == (
        "query() runs SELECT and MATCH statements on this store's collection 'docs', and the statement "
        "names 'other': open a store on that collection to read it"
    )


def test_an_aggregate_returns_its_rows():
    collection = _Collection([{"count": 3}])

    assert _run(collection, "SELECT COUNT(*) FROM docs") == (AGGREGATE, [{"count": 3}])


def test_a_group_by_without_a_group_returns_no_row():
    assert _run(_Collection([]), "SELECT cat, COUNT(*) FROM docs GROUP BY cat") == (AGGREGATE, [])


@pytest.mark.parametrize(
    "statement",
    ["SELECT COUNT(*) FROM docs WHERE cat = 'none'", "SELECT MAX(n), MIN(n) FROM docs WHERE n > 100"],
)
def test_an_aggregate_without_group_by_answered_with_no_row_is_an_error_naming_it(statement):
    """Review r4 M2: 8.2.0 answers it with ``[]``; it always has one row."""
    with pytest.raises(RuntimeError) as refusal:
        _run(_Collection([]), statement)

    message = str(refusal.value)
    assert "answered the aggregate statement with no row" in message
    assert "without GROUP BY always has exactly one" in message
    assert velesdb.__version__ in message


def test_an_aggregate_the_binding_answers_with_points_is_an_error_naming_it():
    collection = _Collection([POINT, POINT])

    with pytest.raises(RuntimeError) as refusal:
        _run(collection, "SELECT COUNT(*) FROM docs")

    message = str(refusal.value)
    assert "answered the aggregate statement with points" in message
    assert velesdb.__version__ in message


# ---------------------------------------------------------------------------
# identifiers in a statement an adapter writes
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("name", ["plain", "my-docs", "9lives", "select", "order", 'a"b', "été"])
def test_a_quoted_identifier_parses_back_to_the_name(name):
    from velesdb_common.statements import quote_identifier

    statement = f"SELECT * FROM {quote_identifier(name)} LIMIT 1"

    assert classify(statement).collection == name


def test_an_identifier_is_double_quoted_and_its_quotes_doubled():
    from velesdb_common.statements import quote_column, quote_identifier

    assert quote_identifier("my-docs") == '"my-docs"'
    assert quote_identifier('a"b') == '"a""b"'
    assert quote_column("meta.lang") == '"meta"."lang"'
    assert quote_column("text") == '"text"'
