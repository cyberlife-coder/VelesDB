"""A store's storage mode is its collection's, or the store says so.

Before: ``storage_mode`` was used to create the collection and ignored on
reopen. A store built with ``storage_mode="sq8"`` on a collection stored in
``full`` searched and wrote without a word, and ``get_collection_info``
still reported ``full`` (review probe p20_storage).
"""

from __future__ import annotations

import pytest
from llama_index.core.vector_stores.types import VectorStoreQuery

from conftest import embed, text_node


def _query(store):
    return store.query(VectorStoreQuery(query_embedding=embed("alpha"), similarity_top_k=1))


@pytest.fixture
def full_database(make_store):
    writer = make_store(storage_mode="full")
    writer.add([text_node("1", "alpha"), text_node("2", "beta")])
    writer.flush()


OPENERS = {
    "query": _query,
    "add": lambda s: s.add([text_node("4", "delta")]),
    "get_nodes": lambda s: s.get_nodes(["1"]),
    "get_collection_info": lambda s: s.get_collection_info(),
}


@pytest.mark.parametrize("name", sorted(OPENERS))
def test_another_storage_mode_than_the_stored_one_is_refused(make_store, full_database, name):
    store = make_store(storage_mode="sq8")

    with pytest.raises(ValueError) as refusal:
        OPENERS[name](store)

    message = str(refusal.value)
    assert "'docs'" in message and "'full'" in message and "'sq8'" in message
    assert "storage_mode='full'" in message


@pytest.mark.parametrize("mode", ["full", "f32", "F32"])
def test_the_stored_storage_mode_under_any_of_its_names_is_accepted(make_store, full_database, mode):
    found = _query(make_store(storage_mode=mode)).nodes

    assert [n.text for n in found] == ["alpha"]


QUANTIZED = ["sq8", "binary", "pq", "rabitq"]


@pytest.mark.parametrize("mode", QUANTIZED)
def test_a_store_that_asks_no_storage_mode_opens_any_stored_one(make_store, mode):
    """The default asks nothing: review r2 L1 (``"full"`` refused every other)."""
    writer = make_store(storage_mode=mode)
    writer.add([text_node("1", "alpha"), text_node("2", "beta")])

    reader = make_store()

    assert [n.text for n in reader.get_nodes(["1"])] == ["alpha"]
    reader.add([text_node("3", "gamma")])
    assert reader.get_collection_info()["storage_mode"] == mode


def test_a_store_that_asks_no_storage_mode_creates_full(make_store):
    store = make_store()
    store.add([text_node("1", "alpha")])

    assert store.get_collection_info()["storage_mode"] == "full"


def test_full_asked_by_name_is_still_compared(make_store):
    make_store(storage_mode="sq8").add([text_node("1", "alpha")])

    with pytest.raises(ValueError, match="storage_mode='sq8'"):
        make_store(storage_mode="full").get_nodes(["1"])
