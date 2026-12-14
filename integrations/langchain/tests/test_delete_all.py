"""``delete()`` without ids names what deletes everything.

Before: ``delete()`` / ``delete(None)`` returned ``None`` and deleted
nothing, where LangChain documents ``None`` as "delete all" (review C-L9).
"""

from __future__ import annotations

import pytest


@pytest.mark.parametrize("call", [lambda s: s.delete(), lambda s: s.delete(None)], ids=["no-argument", "None"])
def test_delete_without_ids_is_refused_naming_what_deletes_all(make_store, call):
    store = make_store()
    store.add_texts(["alpha"], ids=["a"])

    with pytest.raises(ValueError, match=r"delete_collection"):
        call(store)

    assert [d.id for d in store.get_by_ids(["a"])] == ["a"]


def test_the_named_call_deletes_all(make_store):
    store = make_store()
    store.add_texts(["alpha"], ids=["a"])

    store.client.delete_collection(store.collection_name)

    assert make_store().get_by_ids(["a"]) == []
