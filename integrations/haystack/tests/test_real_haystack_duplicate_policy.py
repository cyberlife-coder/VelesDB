"""``write_documents``'s ``policy``: a ``DuplicatePolicy``, honoured inside one batch too.

Before: a ``policy`` that was not a ``DuplicatePolicy`` (``"fail"``,
``None``, a typo) was compared against the enum, matched nothing, and the
write overwrote like ``OVERWRITE``. And the policy only looked at what was
already stored: two documents with one id in the same batch were both
"written" under ``FAIL``, the second overwrote the first under ``SKIP``,
and the returned count said 2 for the one document stored.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402
from haystack.document_stores.errors import DuplicateDocumentError  # noqa: E402
from haystack.document_stores.types import DuplicatePolicy  # noqa: E402

from .conftest import embed  # noqa: E402

WRITES = {
    "write_documents": lambda store, docs, **kw: store.write_documents(docs, **kw),
    "write_documents_streaming": lambda store, docs, **kw: store.write_documents_streaming(docs, **kw),
}


def _doc(doc_id, content):
    return Document(id=doc_id, content=content, embedding=embed(content))


def _stored(store):
    store.flush()
    return {doc.id: doc.content for doc in store.filter_documents()}


@pytest.fixture
def store(make_store):
    store = make_store()
    store.enable_streaming()
    store.write_documents([_doc("kept", "original")])
    return store


def _eventually_stored(store, expected):
    """The streaming channel makes a write visible after its flush interval."""
    import time

    for _ in range(50):
        if _stored(store) == expected:
            return True
        time.sleep(0.05)
    return _stored(store) == expected


@pytest.mark.parametrize("write", WRITES)
@pytest.mark.parametrize("policy", ["fail", "skip", "overwrite", None, "bogus", 1])
def test_a_policy_that_is_not_a_duplicate_policy_is_refused(store, write, policy):
    with pytest.raises(ValueError, match=rf"policy must be a DuplicatePolicy.*{policy!r}"):
        WRITES[write](store, [_doc("kept", "CHANGED")], policy=policy)

    assert _stored(store) == {"kept": "original"}


@pytest.mark.parametrize("write", WRITES)
def test_fail_refuses_an_id_twice_in_one_batch_and_writes_nothing(store, write):
    with pytest.raises(DuplicateDocumentError, match="twin"):
        WRITES[write](store, [_doc("twin", "one"), _doc("new", "n"), _doc("twin", "two")],
                      policy=DuplicatePolicy.FAIL)

    assert _stored(store) == {"kept": "original"}


@pytest.mark.parametrize("write", WRITES)
def test_skip_keeps_the_first_of_an_id_twice_in_one_batch(store, write):
    written = WRITES[write](store, [_doc("twin", "one"), _doc("twin", "two"), _doc("kept", "CHANGED")],
                            policy=DuplicatePolicy.SKIP)

    assert written == 1
    assert _eventually_stored(store, {"kept": "original", "twin": "one"})


@pytest.mark.parametrize("write", WRITES)
@pytest.mark.parametrize("policy", [DuplicatePolicy.OVERWRITE, DuplicatePolicy.NONE])
def test_overwrite_keeps_the_last_of_an_id_twice_in_one_batch(store, write, policy):
    written = WRITES[write](store, [_doc("twin", "one"), _doc("twin", "two")], policy=policy)

    assert written == 1
    assert _eventually_stored(store, {"kept": "original", "twin": "two"})


def test_a_sparse_vector_stays_with_the_document_the_policy_keeps(make_store):
    import velesdb
    from velesdb_common.ids import point_id

    store = make_store()
    store.write_documents(
        [_doc("twin", "one"), _doc("twin", "two")],
        policy=DuplicatePolicy.SKIP,
        sparse_vectors=[{1: 1.0}, {2: 1.0}],
    )
    collection = store._open_existing_collection()

    hits = collection.search_request(velesdb.SearchOptions(sparse_vector={1: 1.0}, k=5))
    misses = collection.search_request(velesdb.SearchOptions(sparse_vector={2: 1.0}, k=5))

    assert [hit["id"] for hit in hits] == [point_id("twin")]
    assert misses == []
