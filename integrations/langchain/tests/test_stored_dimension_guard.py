"""A write whose vectors do not have the stored collection's length is refused by the store.

`CollectionAdminMixin._write_points` checks every vector against the stored
collection's dimension before anything is sent: a streamed vector of another
length is accepted by `velesdb` 8.2.0 and never stored. No test pinned that
check (review r3 L2): with it removed, the tree engine still refused the
plain writes itself, and only the streaming ones changed. Each write here
must be refused by the store's own check — its message names the
collection — and leave the collection as it was, on both bindings.
"""

from __future__ import annotations

from typing import List

import pytest

velesdb = pytest.importorskip("velesdb")

from .conftest import HashEmbeddings  # noqa: E402


class _ShortEmbeddings(HashEmbeddings):
    """Four of the stored eight dimensions."""

    def embed_query(self, text: str) -> List[float]:
        return super().embed_query(text)[:4]


WRITES = {
    "add_texts": lambda store: store.add_texts(["beta"], ids=["2"]),
    "add_texts_streaming": lambda store: store.add_texts_streaming(["beta"], ids=["2"]),
    "stream_insert": lambda store: store.stream_insert(["beta"], ids=["2"]),
}


@pytest.mark.parametrize("write", sorted(WRITES))
def test_a_vector_of_another_length_than_the_stored_ones_is_refused(make_store, write):
    store = make_store()
    store.add_texts(["alpha"], ids=["1"])
    store.enable_streaming()
    store._embedding = _ShortEmbeddings()

    with pytest.raises(velesdb.DimensionMismatchError, match=r"Expected 8 dimensions \(collection 'docs'\), got 4"):
        WRITES[write](store)

    store.flush()
    kept = store.get_by_ids(["1", "2"])
    assert [(document.id, document.page_content) for document in kept] == [("1", "alpha")]
