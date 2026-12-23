"""``delete_collection()`` through one store is seen by every store on the path.

Before (review r3 M1): each store kept its own handle. When store ``B``
dropped the collection, store ``A`` on the same path and collection still
answered from the dropped one, and ``A``'s next write failed on the
engine. A store built with another setting than the stored collection's
could not drop it at all (review r3 L3).
"""

from __future__ import annotations

from conftest import text_node


def test_a_drop_through_one_store_is_seen_by_the_other(make_store):
    a, b = make_store(), make_store()
    a.add([text_node("a")])
    assert [n.node_id for n in b.get_nodes(["a"])] == ["a"]

    assert b.delete_collection() is True

    assert a.get_nodes(["a"]) == []
    assert a.delete_collection() is False

    a.add([text_node("b")])

    assert [n.node_id for n in b.get_nodes(["a", "b"])] == ["b"]
    assert a.delete_collection() is True
    assert b.get_nodes(["b"]) == []


def test_a_store_built_with_another_metric_drops_the_collection(make_store):
    make_store(metric="euclidean").add([text_node("a")])
    other = make_store()

    assert other.delete_collection() is True
    assert other._get_db().get_collection("docs") is None
