"""Where the store's ``search_quality`` applies: every dense search the engine can tune.

Before: only ``query()`` in the default mode read it, while the README and
the constructor said "for all queries". ``query_ids`` — a dense search
through the same engine call — ran without it. It applies there now; the
searches the engine takes no preset for (a batch, a fused multi-query, an
explicit ``ef_search``, the text and hybrid modes, a dense + sparse search)
are the ones the README lists.
"""

from __future__ import annotations

import pytest

from conftest import embed, text_node


@pytest.fixture
def asked(monkeypatch):
    calls = []
    from llamaindex_velesdb import search_ops

    real = search_ops.vector_search
    monkeypatch.setattr(
        search_ops,
        "vector_search",
        lambda *args, **options: calls.append(options) or real(*args, **options),
    )
    return calls


def test_query_ids_applies_the_stores_quality(make_store, asked):
    store = make_store(search_quality="accurate")
    store.add([text_node("alpha"), text_node("beta")])

    assert store.query_ids(embed("alpha"), top_k=1) == ["alpha"]
    assert [options.get("search_quality") for options in asked] == ["accurate"]


def test_query_ids_without_a_store_quality_asks_for_none(make_store, asked):
    store = make_store()
    store.add([text_node("alpha")])

    store.query_ids(embed("alpha"), top_k=1)

    assert [options.get("search_quality") for options in asked] == [None]
