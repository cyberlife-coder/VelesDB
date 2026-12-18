"""The engine's own verdicts on a parsed statement.

``ParsedStatement.is_aggregation()`` is core's ``Query::is_aggregation``,
the test ``Database.execute_query`` refuses an aggregation by and every
surface routes one to the aggregate engine by: a client asks it instead of
guessing from ``has_group_by()`` or the projection's text. A vector
``GROUP BY`` (``GROUP BY`` over a ``NEAR`` search) groups search hits and is
no aggregation. ``ParsedStatement.is_select_edges()`` is core's
``Query::is_select_edges_query``: ``SELECT EDGES`` reads, so ``is_dml()`` is
false for it, and this is how a client finds it.
"""

import pytest

from velesdb import VelesQL, VelesQLSyntaxError

AGGREGATIONS = [
    "SELECT COUNT(*) FROM docs",
    "SELECT COUNT(x) FROM docs",
    "SELECT SUM(x) FROM docs",
    "SELECT AVG(x) FROM docs",
    "SELECT MIN(x) FROM docs",
    "SELECT MAX(x) FROM docs",
    "SELECT cat FROM docs GROUP BY cat",
    "SELECT cat, COUNT(*) FROM docs GROUP BY cat HAVING COUNT(*) > 1",
    "SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM other",
]

NOT_AGGREGATIONS = [
    "SELECT * FROM docs",
    "SELECT Count FROM docs",
    "SELECT Max, count FROM docs",
    "SELECT * FROM docs WHERE x < (SELECT MAX(x) FROM other)",
    "SELECT * FROM docs WHERE vector NEAR $v GROUP BY cat LIMIT 5",
    "MATCH (a)-[:R]->(b) RETURN a, b",
    "SELECT EDGES FROM docs",
    "DELETE FROM docs WHERE x = 1",
]


@pytest.mark.parametrize("sql", AGGREGATIONS)
def test_an_aggregation_is_one(sql):
    assert VelesQL.parse(sql).is_aggregation() is True


@pytest.mark.parametrize("sql", NOT_AGGREGATIONS)
def test_a_statement_that_aggregates_no_rows_is_none(sql):
    assert VelesQL.parse(sql).is_aggregation() is False


def test_a_match_return_takes_no_aggregate():
    # A MATCH has no aggregation to report: its RETURN names bound aliases
    # and properties, and an aggregate there does not parse.
    with pytest.raises(VelesQLSyntaxError):
        VelesQL.parse("MATCH (a)-[:R]->(b) RETURN count(b)")


def test_select_edges_is_found_by_its_own_predicate():
    edges = VelesQL.parse("SELECT EDGES FROM docs")
    assert edges.is_select_edges() is True
    assert edges.is_dml() is False
    for sql in ["SELECT * FROM docs", "DELETE EDGE 1 FROM docs", "INSERT EDGE INTO docs (source = 1, target = 2, label = 'R')"]:
        parsed = VelesQL.parse(sql)
        assert parsed.is_select_edges() is False, sql
