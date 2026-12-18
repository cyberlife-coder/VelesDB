"""A statement is admitted only if every collection it reads is the store's.

Before: the rule read the statement's first ``FROM`` alone. A ``JOIN``
read another collection into the store's results, a ``UNION`` /
``INTERSECT`` / ``EXCEPT`` named another collection after the first
``FROM``, and a ``_collection`` parameter pointed a ``MATCH`` elsewhere —
all passed (review r2 M3). The parse does not name a JOIN's or a compound
query's other collections on any binding, so those shapes are refused
by name; the rule fails closed.
"""

from __future__ import annotations

import pytest

import velesdb

from velesdb_common.statements import (  # noqa: E402
    MATCH_ONLY,
    READ,
    SELECT_AND_MATCH,
    admit_read_statement,
    refuse_collection_param,
)


@pytest.mark.parametrize(
    "statement, word",
    [
        ("SELECT * FROM docs JOIN other ON docs.id = other.id", "JOIN"),
        ("SELECT * FROM docs LEFT JOIN docs AS d2 ON docs.id = d2.id", "JOIN"),
        ("SELECT * FROM docs UNION SELECT * FROM other", "UNION"),
        ("select * from docs union all select * from other", "UNION"),
        ("SELECT * FROM docs INTERSECT SELECT * FROM other", "INTERSECT"),
        ("SELECT * FROM docs EXCEPT SELECT * FROM other", "EXCEPT"),
    ],
)
def test_a_statement_reading_a_collection_the_parse_does_not_name_is_refused(statement, word):
    try:
        velesdb.VelesQL.parse(statement)
    except velesdb.VelesQLSyntaxError:
        pytest.skip("this grammar does not parse the shape")

    with pytest.raises(ValueError) as refusal:
        admit_read_statement("query", statement, "docs", runs=SELECT_AND_MATCH)

    message = str(refusal.value)
    assert message.startswith(f"query() runs SELECT and MATCH statements on this store's collection 'docs', and a {word}")
    assert "Database.execute_query" in message


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE text = 'union of the join'",
        'SELECT "union" FROM docs',
        "SELECT * FROM docs AS d WHERE d.cat = 'a'",
        "MATCH (a)-[r]->(b) RETURN a LIMIT 3",
    ],
)
def test_a_word_in_a_literal_or_a_quoted_name_is_not_a_clause(statement):
    assert admit_read_statement("query", statement, "docs", runs=SELECT_AND_MATCH).kind == READ


@pytest.mark.parametrize("params", [{"_collection": "other"}, {"_collection": "docs", "v": 1}])
def test_a_collection_parameter_is_refused(params):
    with pytest.raises(ValueError, match=r"match_query\(\) runs MATCH statements on this store's collection 'docs'.*'_collection'"):
        refuse_collection_param("match_query", params, "docs", runs=MATCH_ONLY, match=True)


@pytest.mark.parametrize("params", [None, {}, {"v": [1.0, 0.0]}])
@pytest.mark.parametrize("match", [True, False])
def test_other_parameters_pass(params, match):
    refuse_collection_param("match_query", params, "docs", match=match)


@pytest.mark.parametrize(
    "statement, remedy",
    [
        ("MATCH (a) RETURN a", "open a store on that collection to run it there, without the parameter"),
        ("SELECT * FROM docs LIMIT 3", "drop the '_collection' parameter"),
        ("SELECT COUNT(*) FROM docs", "drop the '_collection' parameter"),
    ],
    ids=["match", "select", "aggregate"],
)
def test_admission_reads_the_parameters_and_words_the_remedy_by_the_statement_kind(statement, remedy):
    """The engine runs a MATCH on the collection ``_collection`` names, and
    a SELECT on the one its FROM names, whatever ``_collection`` says."""
    with pytest.raises(ValueError, match="'_collection'") as refused:
        admit_read_statement("query", statement, "docs", {"_collection": "other"}, runs=SELECT_AND_MATCH)
    assert str(refused.value).rsplit(": ", 1)[1] == remedy
