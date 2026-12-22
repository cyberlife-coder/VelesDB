"""``delete_collection()`` drops the collection and the store's handle together.

Dropping it through ``store.client`` left the store bound to the dropped
collection (review r2 M1). The next write creates it again from the store's
settings. ``clear()`` is the call that empties the store and keeps it.
"""

from __future__ import annotations

from conftest import text_node


def test_it_drops_the_collection_and_the_next_add_creates_it_again(make_store):
    store = make_store()
    store.add([text_node("a"), text_node("b")])

    assert store.delete_collection() is True
    assert store.get_nodes(["a", "b"]) == []

    store.add([text_node("c")])

    assert [node.node_id for node in store.get_nodes(["a", "b", "c"])] == ["c"]
    assert [node.node_id for node in make_store().get_nodes(["a", "b", "c"])] == ["c"]


def test_without_a_collection_it_drops_nothing(make_store):
    store = make_store()

    assert store.delete_collection() is False
    assert store._get_db().get_collection("docs") is None
