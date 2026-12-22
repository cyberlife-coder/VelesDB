"""A statement is admitted only if every collection it reads is the store's.

Before: the rule read the statement's first ``FROM`` alone. A ``JOIN``
read another collection into the store's results, a ``UNION`` /
``INTERSECT`` / ``EXCEPT`` named another collection after the first
``FROM``, and a ``_collection`` parameter, which a store's statement never reads —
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
from velesdb_test_bindings import WithoutVerdicts, parsed_as


@pytest.fixture
def fallback():
    """The binding names no collection a statement reads: the fallback decides."""
    with parsed_as(WithoutVerdicts):
        yield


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
def test_a_statement_reading_a_collection_the_parse_does_not_name_is_refused(fallback, statement, word):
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
        refuse_collection_param("match_query", params, "docs", runs=MATCH_ONLY)


@pytest.mark.parametrize("params", [None, {}, {"v": [1.0, 0.0]}])
def test_other_parameters_pass(params):
    refuse_collection_param("match_query", params, "docs")


ELSEWHERE = "open a store on 'other' and run the statement there, with 'other' as its collection and without the parameter"
DROP = "drop the '_collection' parameter"


@pytest.mark.parametrize("statement", ["MATCH (a) RETURN a", "SELECT * FROM docs LIMIT 3", "SELECT COUNT(*) FROM docs"])
@pytest.mark.parametrize(
    "named, remedy", [("other", ELSEWHERE), ("docs", DROP), ("", DROP), (None, DROP), (7, DROP)],
    ids=["another", "its own", "empty", "none", "not a name"],
)
def test_one_reason_for_every_kind_and_the_change_chosen_by_the_name(statement, named, remedy):
    """A store's statement reads the store's own collection whatever its
    kind (the binding names it in every statement it runs), and
    ``_collection`` never changes it. Naming another collection, the change
    is to run it on a store of that one; else, to drop the parameter."""
    with pytest.raises(ValueError, match="'_collection'") as refused:
        admit_read_statement("query", statement, "docs", {"_collection": named}, runs=SELECT_AND_MATCH)
    message = str(refused.value)
    assert message.rsplit(": ", 1)[1] == remedy
    assert f"'_collection' ({named!r}), which never changes it (a store's statement reads the store's own collection)" in message
