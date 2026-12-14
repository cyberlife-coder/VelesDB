"""What each ``DuplicatePolicy`` does with two ids that name one point (review r2 L4).

A document id is stored under a point id: a canonical decimal id under
that integer, any other id under a 63-bit hash of it. Two ids meet on one
point when a decimal id names the integer another id hashes to. The README said such a
collision was detected; it is under ``FAIL`` and inside one batch, not
across writes under the other policies. These tests pin what the README now
says, policy by policy.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack import Document  # noqa: E402
from haystack.document_stores.types import DuplicatePolicy  # noqa: E402

from velesdb_common.ids import point_id  # noqa: E402

from .conftest import DIMENSION  # noqa: E402

VECTOR = [0.5] * DIMENSION
FIRST = "alpha"
SAME_POINT = str(point_id(FIRST))  # a decimal id naming the point "alpha" is stored under


def _doc(doc_id):
    return Document(id=doc_id, content=doc_id, embedding=VECTOR)


@pytest.mark.parametrize("policy", list(DuplicatePolicy))
def test_two_colliding_ids_in_one_batch_are_refused_under_every_policy(make_store, policy):
    store = make_store()

    with pytest.raises(ValueError, match="Point id collision in write batch"):
        store.write_documents([_doc(FIRST), _doc(SAME_POINT)], policy=policy)

    assert store.count_documents() == 0


def test_fail_refuses_an_id_that_meets_a_stored_one(make_store):
    store = make_store()
    store.write_documents([_doc(FIRST)])

    with pytest.raises(ValueError, match="Point id collision on write"):
        store.write_documents([_doc(SAME_POINT)], policy=DuplicatePolicy.FAIL)

    assert [doc.id for doc in store.filter_documents()] == [FIRST]


def test_skip_keeps_the_stored_document_and_writes_nothing(make_store):
    store = make_store()
    store.write_documents([_doc(FIRST)])

    assert store.write_documents([_doc(SAME_POINT)], policy=DuplicatePolicy.SKIP) == 0
    assert [doc.id for doc in store.filter_documents()] == [FIRST]


@pytest.mark.parametrize("policy", [DuplicatePolicy.NONE, DuplicatePolicy.OVERWRITE])
def test_none_and_overwrite_replace_the_stored_document(make_store, policy):
    store = make_store()
    store.write_documents([_doc(FIRST)])

    assert store.write_documents([_doc(SAME_POINT)], policy=policy) == 1
    assert [doc.id for doc in store.filter_documents()] == [SAME_POINT]
