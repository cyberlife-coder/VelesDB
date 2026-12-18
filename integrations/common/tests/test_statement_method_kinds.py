"""Each read method says which statement kinds it runs, once (review r7 L2).

The one admission took no kinds, so every refusal said "runs SELECT and
MATCH statements", and ``match_query("SELECT ...")`` was admitted and
reached the engine, which refused it in its own words. Now the method
names its kinds: ``query()`` / ``velesql()`` and ``explain()`` run
``SELECT`` and ``MATCH``, ``match_query()`` a ``MATCH``, ``aggregate()``
a ``SELECT``; a read of another kind is refused by name before the
engine, and every refusal names the method's own kinds.
"""

from __future__ import annotations

import pytest

import velesdb  # noqa: F401  (the parse is the binding's)

from velesdb_common.statements import (
    MATCH_ONLY,
    SELECT_AND_MATCH,
    SELECT_ONLY,
    admit_read_statement,
)

OWN = "docs"
METHODS = [
    ("query", SELECT_AND_MATCH, "SELECT and MATCH"),
    ("velesql", SELECT_AND_MATCH, "SELECT and MATCH"),
    ("explain", SELECT_AND_MATCH, "SELECT and MATCH"),
    ("match_query", MATCH_ONLY, "MATCH"),
    ("aggregate", SELECT_ONLY, "SELECT"),
]
READS = {"SELECT": "SELECT * FROM docs LIMIT 5", "MATCH": "MATCH (a) RETURN a LIMIT 5"}
ELSEWHERE = {"SELECT": "query() or velesql(), whichever this store has", "MATCH": "match_query()"}
REFUSED = [
    ("DELETE FROM docs WHERE id = 1", "this one writes"),
    ("DROP COLLECTION docs", "this one changes the schema"),
    ("SELECT EDGES FROM docs", "SELECT EDGES is not supported here"),
    ("EXPLAIN SELECT * FROM docs", "this one is an EXPLAIN"),
]
IDS = [method for method, _runs, _spelled in METHODS]


def _refusal(method, statement, runs) -> str:
    with pytest.raises(ValueError) as refused:
        admit_read_statement(method, statement, OWN, runs=runs)
    return str(refused.value)


@pytest.mark.parametrize("method, runs, spelled", METHODS, ids=IDS)
def test_a_method_admits_each_kind_it_runs(method, runs, spelled):
    for kind in runs:
        admit_read_statement(method, READS[kind], OWN, runs=runs)


@pytest.mark.parametrize("method, runs, spelled", METHODS, ids=IDS)
def test_a_read_of_a_kind_the_method_does_not_run_is_refused_by_name(method, runs, spelled):
    for kind in sorted(set(READS) - set(runs)):
        message = _refusal(method, READS[kind], runs)

        assert message == (
            f"{method}() runs {spelled} statements only, and this one is a {kind}: "
            f"run it through {ELSEWHERE[kind]}"
        )


@pytest.mark.parametrize("method, runs, spelled", METHODS, ids=IDS)
def test_every_refusal_names_the_method_s_own_kinds(method, runs, spelled):
    for statement, says in REFUSED:
        message = _refusal(method, statement, runs)

        assert message.startswith(f"{method}() runs {spelled} statements"), message
        assert says in message
    message = _refusal(method, "SHOW COLLECTIONS", runs)
    assert f"this one is not a {' or a '.join(runs)}:" in message


def test_the_kinds_are_the_caller_s_to_say():
    with pytest.raises(TypeError):
        admit_read_statement("query", READS["SELECT"], OWN)  # type: ignore[call-arg]
