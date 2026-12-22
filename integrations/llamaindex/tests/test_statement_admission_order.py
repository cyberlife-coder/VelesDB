"""A statement is admitted before the store's collection is looked up.

``velesql()`` on a store that holds no collection yet refuses what it never
runs (a ``DELETE``, another collection, a statement that does not parse,
an ``EXPLAIN``) with its own opening, as ``aggregate()`` and ``explain()``
do, and names the missing collection only for a statement that would run.
"""

from __future__ import annotations

import pytest

REFUSED = [
    "DELETE FROM docs WHERE id = 1",
    "SELECT * FROM other LIMIT 5",
    "SELECT * FROM",
    "EXPLAIN SELECT * FROM docs",
]
METHODS = [
    ("velesql", "velesql() runs SELECT and MATCH statements"),
    ("aggregate", "aggregate() runs SELECT statements"),
    ("explain", "explain() runs SELECT and MATCH statements"),
]


@pytest.mark.parametrize("method, opening", METHODS, ids=[method for method, _o in METHODS])
@pytest.mark.parametrize("statement", REFUSED, ids=["delete", "other", "malformed", "explain"])
def test_a_statement_never_run_is_refused_before_the_collection_is_missed(make_store, method, opening, statement):
    with pytest.raises(ValueError) as refused:
        getattr(make_store(), method)(statement)

    assert str(refused.value).startswith(opening), refused.value


@pytest.mark.parametrize("method, statement", [("velesql", "SELECT * FROM docs LIMIT 5"), ("aggregate", "SELECT COUNT(*) FROM docs")])
def test_a_statement_that_would_run_names_the_missing_collection(make_store, method, statement):
    with pytest.raises(ValueError, match="Collection 'docs' does not exist"):
        getattr(make_store(), method)(statement)
