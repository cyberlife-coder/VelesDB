"""Following an ``aggregate()`` refusal's remedy as written gives the aggregate.

Without the engine's list of the collections a statement reads (the
published 8.2.0 has none), ``aggregate()`` refuses a ``--`` comment and
a ``UNION``. Its remedy used to be ``Database.execute_query``, which on
velesdb 8.2.0 answers an aggregate with points and refuses an aggregation
as a ``UNION`` operand. The remedy now says what to change, and the
changed statement is the aggregate asked for wherever the binding answers
aggregates; on a wheel that answers them with points (the published 8.2.0)
it is refused as such, and never answered with points.
"""

from __future__ import annotations

import re

import pytest

from velesdb_test_bindings import WithoutVerdicts, parsed_as

COUNT = "SELECT COUNT(*) FROM docs WHERE cat = 'a'"


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["alpha", "beta", "gamma"], metadatas=[{"cat": "a"}, {"cat": "a"}, {"cat": "b"}], ids=["1", "2", "3"])
    with parsed_as(WithoutVerdicts):
        yield built


def _answers_aggregates(store) -> bool:
    try:
        store.aggregate("SELECT COUNT(*) FROM docs")
    except RuntimeError:
        return False
    return True


def _refusal(store, statement: str) -> str:
    with pytest.raises(ValueError) as refused:
        store.aggregate(statement)
    message = str(refused.value)
    assert "execute_query" not in message, message
    return message


def _check(store, statement: str, expected) -> None:
    if _answers_aggregates(store):
        assert store.aggregate(statement) == expected
    else:
        with pytest.raises(RuntimeError, match="answered the aggregate statement with points"):
            store.aggregate(statement)


def test_removing_the_comment_gives_the_aggregate(store):
    statement = COUNT + " -- the a's"
    message = _refusal(store, statement)
    assert "remove the '--' comment" in message

    _check(store, re.sub(r"\s*--.*$", "", statement), [{"count": 2}])


def test_running_each_select_of_the_union_on_its_own_gives_each_aggregate(store):
    other = "SELECT COUNT(*) FROM docs WHERE cat = 'b'"
    message = _refusal(store, f"{COUNT} UNION {other}")
    assert "run each SELECT of the UNION through aggregate() on its own" in message

    _check(store, COUNT, [{"count": 2}])
    _check(store, other, [{"count": 1}])
