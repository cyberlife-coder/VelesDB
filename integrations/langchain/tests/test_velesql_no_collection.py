"""On a store with no collection, a search finds nothing and a statement raises.

Before: the two adapters disagreed. LangChain's ``query`` and
``match_query`` raised "Collection not initialized" where LlamaIndex's
``velesql`` and ``match_query`` returned an empty result, and LangChain's
``text_search`` / ``contains_text_search`` raised where every other search
of the same store, and LlamaIndex's two, returned nothing.
"""

from __future__ import annotations

import pytest

STATEMENTS = {
    "query": lambda s: s.query("SELECT * FROM docs LIMIT 5"),
    "match_query": lambda s: s.match_query("MATCH (a) RETURN a LIMIT 1"),
    "explain": lambda s: s.explain("SELECT * FROM docs LIMIT 5"),
    "explain_query": lambda s: s.explain_query("SELECT * FROM docs LIMIT 5"),
}
SEARCHES = {
    "text_search": lambda s: s.text_search("alpha"),
    "contains_text_search": lambda s: s.contains_text_search("docs", "text", "alph"),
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
    assert store._get_db().list_collections() == []


@pytest.mark.parametrize("name", sorted(SEARCHES))
def test_a_text_search_on_a_store_with_no_collection_finds_nothing(make_store, name):
    store = make_store()

    assert SEARCHES[name](store) == []
    assert store._get_db().list_collections() == []


def test_the_statements_run_once_the_collection_exists(make_store):
    store = make_store()
    store.add_texts(["alpha", "beta"])

    assert len(store.query("SELECT * FROM docs LIMIT 5")) == 2
    assert store.explain("SELECT * FROM docs LIMIT 5")
