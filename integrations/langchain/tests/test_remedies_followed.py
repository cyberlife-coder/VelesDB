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

from typing import Dict

import pytest

from velesdb_common.statements import CHANGES, NO_PLAN
from velesdb_common.testing_remedies import FOLLOW, OTHER, PARAM_SHAPES, REACHED, SHAPES_ON, Follower, follow_all, problems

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
        metadatas=[{"cat": "a", "pin": 1}, {"cat": "a", "pin": 2}, {"cat": "b", "pin": 3}],
        ids=["1", "2", "3"],
    )
    VelesDBVectorStore(embedding=HashEmbeddings(), path=str(path), collection_name="other").add_texts(["delta"], ids=["9"])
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


def test_a_collection_parameter_is_dropped_from_a_select_and_followed_to_a_store_for_a_match(followed):
    """A SELECT reads the collection its FROM names, so its trail drops the
    parameter and reads the store's own; a MATCH runs on the collection the
    parameter names, so its trail opens a store there and runs it."""
    outcomes, _reached, query = followed("installed")

    [(key, where, answer)] = _last(outcomes["Pparam", "query"])
    assert (key, where) == ("collection parameter", "docs")
    assert len(answer) == len(query(PARAM_SHAPES["Pparam"][1], None)) == 2  # docs' cat 'a' rows
    [(key, where, _answer)] = _last(outcomes["Mparam", "match_query"])
    assert (key, where) == ("collection parameter of a MATCH", OTHER["_collection"])
    assert outcomes["Mparam", "explain"] is None  # explain() takes no parameters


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
