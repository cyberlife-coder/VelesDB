"""``delete_collection()`` through one store is seen by every store on the path.

Before (review r3 M1): each store kept its own handle. When store ``B``
dropped the collection, store ``A`` on the same path and collection still
answered from the dropped one — ``is_empty()`` was ``False``,
``get_by_ids`` returned the dropped document — and ``A``'s next write
failed on the engine. A store built with another setting than the stored
collection's could not drop it at all (review r3 L3).
"""

from __future__ import annotations

import time


def test_a_drop_through_one_store_is_seen_by_the_other(make_store):
    a, b = make_store(), make_store()
    a.add_texts(["alpha"], ids=["1"])
    assert [d.id for d in b.get_by_ids(["1"])] == ["1"]

    assert b.delete_collection() is True

    assert a.is_empty() is True
    assert a.get_by_ids(["1"]) == []
    assert a.similarity_search("alpha", k=1) == []
    assert a.delete_collection() is False

    assert a.add_texts(["beta"], ids=["2"]) == ["2"]

    assert [d.id for d in b.get_by_ids(["1", "2"])] == ["2"]
    assert a.delete_collection() is True
    assert b.is_empty() is True


def test_a_store_built_with_another_metric_drops_the_collection(make_store):
    make_store(metric="euclidean").add_texts(["alpha"], ids=["1"])
    other = make_store()

    assert other.delete_collection() is True
    assert other.client.get_collection("docs") is None


def test_streaming_is_applied_again_to_the_collection_recreated_after_another_store_dropped_it(make_store):
    a, b = make_store(), make_store()
    a.enable_streaming()
    a.add_texts_streaming(["alpha"], batch_size=1)
    b.delete_collection()

    a.add_texts_streaming(["beta"], batch_size=1)

    deadline = time.monotonic() + 5
    while a.get_collection_info()["point_count"] < 1 and time.monotonic() < deadline:
        time.sleep(0.05)
    assert a.get_collection_info()["point_count"] == 1
