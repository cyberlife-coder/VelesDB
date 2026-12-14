"""On a store with no collection, a VelesQL statement raises — as in LangChain.

Before: ``velesql`` and ``match_query`` returned an empty result where the
LangChain store's ``query`` and ``match_query`` raised, and ``explain``
raised in both. A statement has no "nothing" to answer: ``SELECT COUNT(*)``
on a collection that does not exist is not zero rows.
"""

from __future__ import annotations

import pytest

from conftest import text_node

STATEMENTS = {
    "velesql": lambda s: s.velesql("SELECT * FROM docs LIMIT 5"),
    "match_query": lambda s: s.match_query("MATCH (a) RETURN a LIMIT 1"),
    "explain": lambda s: s.explain("SELECT * FROM docs LIMIT 5"),
    "explain_query": lambda s: s.explain_query("SELECT * FROM docs LIMIT 5"),
}
MESSAGE = (
    "Collection 'docs' does not exist: a VelesQL statement needs a stored "
    "collection to run on. Write to the store first."
)


@pytest.mark.parametrize("name", sorted(STATEMENTS))
def test_a_statement_on_a_store_with_no_collection_raises_the_shared_error(make_store, name):
    store = make_store()

    with pytest.raises(ValueError) as raised:
        STATEMENTS[name](store)

    assert str(raised.value) == MESSAGE
    assert store.client.list_collections() == []


def test_the_statements_run_once_the_collection_exists(make_store):
    store = make_store()
    store.add([text_node("n1", "alpha"), text_node("n2", "beta")])

    assert len(store.velesql("SELECT * FROM docs LIMIT 5").nodes) == 2
    assert store.explain("SELECT * FROM docs LIMIT 5")
