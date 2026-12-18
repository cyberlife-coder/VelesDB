"""SELECT EDGES is named from the statement's real head (review r4 L3).

Before: only ``SELECT`` then ``EDGES`` as the first two words was read as
``SELECT EDGES``. The grammar also reads ``SELECTEDGES`` and ``SELECT
EDGESFROM`` (its keywords have no word boundary) and a head after ``LET``
clauses; those were refused as statements that "write".
"""

from __future__ import annotations

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common.statements import READ, SELECT_AND_MATCH, admit_read_statement  # noqa: E402

OWN = "docs"


def _parses(statement: str) -> None:
    try:
        velesdb.VelesQL.parse(statement)
    except velesdb.VelesQLSyntaxError:
        pytest.skip("this grammar does not parse the shape")


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT EDGES FROM docs LIMIT 5",
        "SELECTEDGES FROM docs",
        "SELECT EDGESFROM docs",
        "SELECTEDGESFROMdocs",
        "LET a = 1 SELECT EDGES FROM docs",
        "LETa = 1 SELECT EDGES FROM docs",
        "LET a = 1 LET b = (2 + a) * 3 SELECTEDGES FROM docs",
        "LET a = -1 SELECT EDGES FROM docs",
        "LET s = similarity() SELECT EDGES FROM docs",
        "LET `x` = b / 2 SELECT EDGES FROM docs",
    ],
)
def test_select_edges_is_refused_as_not_supported_whatever_its_spelling(statement):
    _parses(statement)

    with pytest.raises(ValueError) as refusal:
        admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH)

    message = str(refusal.value)
    assert "SELECT EDGES is not supported here" in message
    assert "writes" not in message


@pytest.mark.parametrize(
    "statement, refused",
    [
        ("SELECT edges_count FROM docs LIMIT 5", None),
        ("LET edges = 1 SELECT * FROM docs LIMIT 5", None),
        ("DELETE FROM docs WHERE x = (SELECT edges FROM docs)", "writes"),
    ],
)
def test_a_statement_that_only_mentions_edges_is_not_select_edges(statement, refused):
    _parses(statement)

    if refused is None:
        assert admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH).kind == READ
        return
    with pytest.raises(ValueError, match=refused):
        admit_read_statement("query", statement, OWN, runs=SELECT_AND_MATCH)
