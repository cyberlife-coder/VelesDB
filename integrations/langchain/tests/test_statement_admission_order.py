"""A statement is admitted before the store's collection is looked up.

On a store that holds no collection yet, ``query()`` said "Collection
'docs' does not exist ... Write to the store first" for a ``DELETE``, a
statement naming another collection, one that does not parse and an
``EXPLAIN``: writing to the store would not have made any of them run.
Every method now refuses what it never runs first, with its own opening,
and names the missing collection only for a statement that would run.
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
    ("query", "query() runs SELECT and MATCH statements"),
    ("aggregate", "aggregate() runs SELECT statements"),
    ("explain", "explain() runs SELECT and MATCH statements"),
]


@pytest.mark.parametrize("method, opening", METHODS, ids=[method for method, _o in METHODS])
@pytest.mark.parametrize("statement", REFUSED, ids=["delete", "other", "malformed", "explain"])
def test_a_statement_never_run_is_refused_before_the_collection_is_missed(make_store, method, opening, statement):
    with pytest.raises(ValueError) as refused:
        getattr(make_store(), method)(statement)

    assert str(refused.value).startswith(opening), refused.value


@pytest.mark.parametrize("method, statement", [("query", "SELECT * FROM docs LIMIT 5"), ("aggregate", "SELECT COUNT(*) FROM docs")])
def test_a_statement_that_would_run_names_the_missing_collection(make_store, method, statement):
    with pytest.raises(ValueError, match="Collection 'docs' does not exist"):
        getattr(make_store(), method)(statement)
