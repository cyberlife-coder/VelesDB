"""``delete()`` without ids names what deletes everything, and that call works.

Before: ``delete()`` / ``delete(None)`` returned ``None`` and deleted
nothing, where LangChain documents ``None`` as "delete all" (review C-L9).
Then the refusal prescribed ``store.client.delete_collection(...)``, which
dropped the collection under the store and left it bound to the dropped
handle: ``is_empty()`` said False, ``get_by_ids`` read the old points, a
search raised ``CollectionNotFoundError`` and the next ``add_texts`` failed
with ``VELES-007`` (review r2 M1). ``store.delete_collection()`` drops the
collection and the store's handle together; the next write creates it again
from the store's settings.
"""

from __future__ import annotations

import pytest


@pytest.mark.parametrize("call", [lambda s: s.delete(), lambda s: s.delete(None)], ids=["no-argument", "None"])
def test_delete_without_ids_is_refused_naming_what_deletes_all(make_store, call):
    store = make_store()
    store.add_texts(["alpha"], ids=["a"])

    with pytest.raises(ValueError, match=r"store\.delete_collection\(\)"):
        call(store)

    assert [d.id for d in store.get_by_ids(["a"])] == ["a"]


def test_the_named_call_empties_the_store_it_is_called_on(make_store):
    store = make_store()
    store.add_texts(["alpha", "beta"], ids=["a", "b"])

    assert store.delete_collection() is True

    assert store.is_empty()
    assert store.get_by_ids(["a", "b"]) == []
    assert store.similarity_search("alpha", k=2) == []
    assert store.collection_name not in store.client.list_collections()


def test_the_next_write_creates_the_collection_again(make_store):
    store = make_store(metric="euclidean")
    store.add_texts(["alpha", "beta"], ids=["a", "b"])
    store.delete_collection()

    store.add_texts(["gamma"], ids=["c"])

    assert [d.id for d in store.get_by_ids(["a", "b", "c"])] == ["c"]
    assert [d.id for d in make_store(metric="euclidean").get_by_ids(["a", "b", "c"])] == ["c"]
    stored = store.client.get_collection(store.collection_name)
    assert stored.info()["metric"] == "euclidean"


def test_without_a_collection_it_drops_nothing_and_creates_nothing(make_store):
    store = make_store()

    assert store.delete_collection() is False
    assert store.collection_name not in store.client.list_collections()


def test_a_streaming_request_carries_over_to_the_new_collection(make_store):
    store = make_store()
    store.add_texts(["alpha"], ids=["a"])
    store.enable_streaming()
    store.delete_collection()

    store.add_texts_streaming(["beta"], ids=["b"])

    assert store._streaming["applied"] is True
