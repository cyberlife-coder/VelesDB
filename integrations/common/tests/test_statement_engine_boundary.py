"""The engine's parse is the own-collection boundary when the binding has one.

A ``velesdb`` binding whose ``ParsedStatement`` has ``read_collections()``
names every collection a statement reads (``FROM``, ``JOIN``, subqueries in
any clause, compound branches, ``MATCH`` annotations). Then that list is the
one verdict: no lexer rule refuses what it admits, and nothing it names
past the store's collection is admitted. A binding without it (the
published 8.2.0 wheel) keeps the fail-closed fallback. The binding is
stood in for here by its own parse, with ``read_collections()`` added.
"""

from __future__ import annotations

from typing import Any, List

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common import statements  # noqa: E402
from velesdb_common.statements import (  # noqa: E402
    READ,
    admit_collections,
    admit_read_statement,
)

OWN = "docs"


class _EngineParse:
    """The binding's parse, with the engine's list of read collections."""

    def __init__(self, parsed: Any, reads: List[str]) -> None:
        self._parsed = parsed
        self._reads = reads

    def __getattr__(self, name: str) -> Any:
        return getattr(self._parsed, name)

    def read_collections(self) -> List[str]:
        return list(self._reads)


@pytest.fixture
def engine_reads(monkeypatch):
    """Make the binding's parse say which collections a statement reads."""
    real = statements._parse

    def reading(*reads: str) -> None:
        monkeypatch.setattr(statements, "_parse", lambda query_str: _EngineParse(real(query_str), list(reads)))

    return reading


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE selected = 1 LIMIT 5",
        "SELECT * FROM docs WHERE x = 1 UNION SELECT * FROM docs",
        "SELECT * FROM docs WHERE n = (SELECT MAX(n) FROM docs) LIMIT 5",
        "SELECT * FROM docs AS a JOIN docs AS b ON a.id = b.id",
    ],
    ids=["bare-keyword-word", "own-union", "own-subquery", "own-join"],
)
def test_what_the_engine_reads_as_the_own_collection_only_is_admitted(engine_reads, statement):
    engine_reads(OWN)

    assert admit_read_statement("query", statement, OWN).kind == READ
    admit_collections("explain", statement, OWN)


@pytest.mark.parametrize(
    "statement",
    ["SELECT * FROM docs LIMIT 5", "MATCH (a) RETURN a LIMIT 5"],
)
def test_another_collection_the_engine_reads_is_refused_by_name(engine_reads, statement):
    engine_reads(OWN, "other")

    for check in (
        lambda: admit_read_statement("query", statement, OWN),
        lambda: admit_collections("match_query", statement, OWN),
    ):
        with pytest.raises(ValueError) as refusal:
            check()
        assert "the statement, as the engine reads it, names 'other'" in str(refusal.value)


def test_a_statement_the_engine_reads_no_collection_from_is_admitted(engine_reads):
    engine_reads()

    admit_collections("match_query", "MATCH (a)-[r]->(b) RETURN a LIMIT 5", OWN)


def test_the_engine_verdict_leaves_the_kind_rules_and_the_parameter_rule(engine_reads):
    engine_reads(OWN)

    with pytest.raises(ValueError, match="SELECT EDGES"):
        admit_read_statement("query", "SELECT EDGES FROM docs LIMIT 5", OWN)
    with pytest.raises(ValueError, match="writes"):
        admit_read_statement("query", "DELETE FROM docs WHERE id = 1", OWN)
    with pytest.raises(ValueError, match="_collection"):
        admit_read_statement("query", "SELECT * FROM docs LIMIT 5", OWN, {"_collection": "other"})


def test_a_binding_without_the_engine_list_keeps_the_fallback():
    parsed = velesdb.VelesQL.parse("SELECT * FROM docs LIMIT 5")
    if callable(getattr(parsed, "read_collections", None)):
        pytest.skip("this binding names the collections a statement reads")

    with pytest.raises(ValueError, match="the word 'selected' holds SELECT"):
        admit_read_statement("query", "SELECT * FROM docs WHERE selected = 1 LIMIT 5", OWN)
