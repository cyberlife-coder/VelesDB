"""Every refusal's remedy, followed as written, gives what the method promised.

The cases are generated: every read method of the store × every statement
shape of :data:`velesdb_common.testing_remedies.SHAPES` (the 33 reviewed
shapes and those that reach the remaining remedies), on the installed
``velesdb`` and on one whose parse lists the collections a statement reads
(a double that lists ``docs``: no released ``velesdb`` has
``read_collections()``; a ``JOIN`` reads another collection, so its shapes
are followed on the installed one only). Each
refusal's remedy is read back by the one table that words them
(``statements.CHANGES``) and followed, step after step, to the answers it
gives (:class:`~velesdb_common.testing_remedies.Follower`). A remedy that
reads as no key of that table, a key with no way to follow it, a key no
case reaches, a remedy that leads to a parse error, and a refusal still
standing after five steps each fail.

What each method promised: an aggregate's rows, never points, through
``aggregate()`` or, converted, through ``query()`` (on a wheel that answers
aggregates with points, the published 8.2.0, the store's named refusal);
a plan from ``explain()``, ``explain_query()`` and an ``EXPLAIN``; rows
from ``query()`` and ``match_query()``, and through
``Database.execute_query`` the rows ``Collection.query`` returns for the
same statement. A write is named to ``Database.execute_query`` from every
read method. ``explain()`` and ``explain_query()`` refuse it by name with no
remedy, since following one would run what was handed in to be planned:
they plan reads only, the refusal ends the trail, and nothing is written.
Three
ends are the statement's own (``ENGINE_ANSWERS``, ``UNPARSED``):
``EXPLAIN MATCH`` does not parse, the engine refuses a ``GROUP BY`` that
selects no aggregate, and, where the binding lists the collections read
and so hands a ``UNION`` of aggregates to the engine as written, the
engine refuses an aggregate as its operand.
"""

from __future__ import annotations

import dataclasses
from typing import Dict

import pytest

from velesdb_common.statements import CHANGES, NO_PLAN
from velesdb_common.testing_remedies import (
    FOLLOW,
    REACHED,
    SHAPES_ON,
    Follower,
    row_sources,
    follow_all,
    problems,
    problem,
)

from .conftest import HashEmbeddings

METHODS = ("query", "aggregate", "match_query", "explain", "explain_query")


def _database(store):
    """The store's ``Database``, which runs ``Database.execute_query``."""
    return store.client


def _store(path):
    from langchain_velesdb import VelesDBVectorStore

    store = VelesDBVectorStore(embedding=HashEmbeddings(), path=str(path), collection_name="docs")
    store.add_texts(
        ["alpha", "beta", "gamma"],
        metadatas=[{"cat": "a", "pin": 1, "src": "docs"}, {"cat": "a", "pin": 2, "src": "docs"}, {"cat": "b", "pin": 3, "src": "docs"}],
        ids=["1", "2", "3"],
    )
    VelesDBVectorStore(embedding=HashEmbeddings(), path=str(path), collection_name="other").add_texts(
        ["delta"], metadatas=[{"cat": "a", "pin": 9, "src": "other"}], ids=["9"]
    )
    return store


def _opener(path):
    """Opens a store on a collection of the database at ``path``, by name."""
    from langchain_velesdb import VelesDBVectorStore

    return lambda name: VelesDBVectorStore(embedding=HashEmbeddings(), path=str(path), collection_name=name)


@pytest.fixture(scope="module")
def followed(tmp_path_factory):
    """Each binding's cases followed once: the outcomes by case, the keys
    reached, and the rows ``Collection.query`` returns for a statement."""
    done: Dict[str, tuple] = {}

    def _on(binding: str) -> tuple:
        if binding not in done:
            path = tmp_path_factory.mktemp("remedies") / "db"
            store = _store(path)
            follower = Follower(
                store, lambda statement: _database(store).execute_query(statement, None), open_store=_opener(path)
            )
            outcomes = follow_all(binding, follower, METHODS)
            done[binding] = outcomes, dict(follower.reached), store._statement_collection().query
        return done[binding]

    return _on


CASES = [(binding, shape) for binding, shapes in SHAPES_ON.items() for shape in shapes]


@pytest.mark.parametrize("binding, shape", CASES, ids=[f"{binding}:{shape}" for binding, shape in CASES])
def test_every_remedy_followed_gives_what_the_method_promised(followed, answers_aggregates, binding, shape):
    outcomes, _reached, query = followed(binding)

    found = problems(
        shape, outcomes, METHODS, answers_aggregates=answers_aggregates, raw=lambda statement: query(statement, None)
    )

    assert found == []


@pytest.mark.parametrize("binding", list(SHAPES_ON))
def test_every_remedy_of_the_table_is_reached_and_followed(followed, binding):
    _outcomes, reached, _query = followed(binding)

    assert set(FOLLOW) == set(CHANGES)
    assert REACHED["installed"] | REACHED["lists collections"] == set(CHANGES)
    assert set(reached) == REACHED[binding]


def _last(outcomes) -> list:
    """The last call of each outcome: its remedy key before it, the store it ran on, and its answer."""
    return [(outcome.calls[-2][2], outcome.store.collection_name, outcome.answer) for outcome in outcomes]


def test_a_collection_parameter_is_followed_to_the_rows_of_the_collection_it_names(followed):
    """A store's statement reads the store's own collection whatever its
    kind, and ``_collection`` never changes it: naming another collection,
    the trail opens a store on it and runs the statement there; naming the
    store's own, it drops the parameter. Either way the rows are the named
    collection's (each row's ``src``)."""
    outcomes, _reached, _query = followed("installed")

    for shape, method, key, named, count in (
        ("Pparam", "query", "collection parameter naming another", "other", 1),
        ("Mparam", "match_query", "collection parameter naming another", "other", 1),
        ("Pown", "query", "collection parameter", "docs", 2),
        ("Mown", "match_query", "collection parameter", "docs", 3),
    ):
        [(followed_key, where, answer)] = _last(outcomes[shape, method])
        assert (followed_key, where) == (key, named), shape
        rows = getattr(answer, "nodes", answer)
        assert len(rows) == count and row_sources(rows) == {named}, (shape, rows)
    assert outcomes["Mparam", "explain"] is None  # explain() takes no parameters


def test_the_check_reads_the_rows_not_the_store_the_trail_ends_on(followed, answers_aggregates):
    """The check of a ``_collection`` trail reads its rows, not the store
    it ended on: the trail handed ``other``, which ended on ``other``'s
    store, is named by :func:`~velesdb_common.testing_remedies.problem`
    once its answer holds ``docs``' rows, both collections' or none."""
    outcomes, _reached, query = followed("installed")
    [own], [param] = outcomes["Pown", "query"], outcomes["Pparam", "query"]
    docs_rows, other_rows = (list(getattr(outcome.answer, "nodes", outcome.answer)) for outcome in (own, param))

    for answer in (docs_rows, docs_rows + other_rows, []):
        judged = dataclasses.replace(param, answer=answer)
        found = problem("Pparam", "query", judged, answers_aggregates, lambda statement: query(statement, None))
        assert found == f"rows of {sorted(row_sources(answer))}, not of 'other', the collection the parameter named"
    assert problem("Pparam", "query", param, answers_aggregates, lambda statement: query(statement, None)) is None


def _ids(store) -> list:
    return sorted(row["id"] for row in store._statement_collection().query("SELECT * FROM docs LIMIT 10", None))


def test_a_plan_method_handed_a_write_refuses_it_by_name_and_nothing_is_written(tmp_path):
    store = _store(tmp_path / "db")
    ids = _ids(store)
    write = f"DELETE FROM docs WHERE id = {ids[0]}"

    refusals = []
    for method in ("explain", "explain_query"):
        with pytest.raises(ValueError) as refused:
            getattr(store, method)(write)
        refusals.append(str(refused.value))
    kept = _ids(store)
    _database(store).execute_query(write, None)

    for method, message in zip(("explain", "explain_query"), refusals):
        assert message.endswith(NO_PLAN.format(method=method, what="a write")), message
        assert "execute_query" not in message and "Database" not in message, message
    assert kept == ids and len(ids) == 3
    assert _ids(store) == ids[1:]  # what the statement does once run: the refusal kept it from running
