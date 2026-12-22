"""What a collection cannot store is asked of the documents a write stores, not of the others.

On a stored collection the ``DuplicatePolicy`` picks those documents first.
Every document of the batch used to be checked before it did: under
``SKIP``, one already stored whose embedding was now of another length (a
new model, a document embedded elsewhere) failed the whole batch, though
it was not to be written.
"""

from __future__ import annotations

import pytest
import velesdb
from haystack import Document
from haystack.document_stores.errors import DuplicateDocumentError
from haystack.document_stores.types import DuplicatePolicy

from .conftest import DIMENSION
from .test_real_haystack_refused_writes import GOOD, _count_when_merged

METHODS = ["write_documents", "write_documents_streaming"]
#: Already stored as ``a``, given again as the collection could not store it.
AGAIN = {
    "other-length": Document(id="a", content="again", embedding=GOOD[:-1]),
    "no-embedding": Document(id="a", content="again"),
    "reserved-meta": Document(id="a", content="again", embedding=GOOD, meta={"_doc_id": "x"}),
}
NEW = Document(id="b", content="b", embedding=GOOD)


@pytest.fixture(params=METHODS)
def write(request, make_store):
    """``write(documents, policy)`` into a collection that holds ``a``."""
    store = make_store()
    store.write_documents([Document(id="a", content="a", embedding=GOOD)])
    if request.param != "write_documents":
        store.enable_streaming()

    def _write(documents, policy):
        return getattr(store, request.param)(documents, policy=policy)

    _write.store = store
    return _write


def _contents(store):
    return {doc.id: doc.content for doc in store.filter_documents()}


@pytest.mark.parametrize("again", sorted(AGAIN))
def test_skip_writes_the_new_document_beside_a_stored_one_it_does_not_check(write, again):
    assert write([AGAIN[again], NEW], DuplicatePolicy.SKIP) == 1

    assert _count_when_merged(write.store, 2) == 2
    assert _contents(write.store) == {"a": "a", "b": "b"}


@pytest.mark.parametrize("again", sorted(AGAIN))
def test_skip_of_stored_documents_only_writes_nothing(write, again):
    assert write([AGAIN[again]], DuplicatePolicy.SKIP) == 0
    assert _contents(write.store) == {"a": "a"}


def test_skip_still_refuses_a_new_document_of_another_length(write):
    new = Document(id="b", content="b", embedding=GOOD[:-1])

    with pytest.raises(velesdb.DimensionMismatchError, match=f"Expected {DIMENSION} dimensions"):
        write([AGAIN["other-length"], new, Document(id="c", content="c", embedding=GOOD)], DuplicatePolicy.SKIP)

    assert _contents(write.store) == {"a": "a"}


@pytest.mark.parametrize("again", sorted(AGAIN))
def test_fail_names_the_duplicate(write, again):
    with pytest.raises(DuplicateDocumentError, match=r"already exist \(policy=FAIL\): \['a'\]"):
        write([AGAIN[again], NEW], DuplicatePolicy.FAIL)

    assert _contents(write.store) == {"a": "a"}


@pytest.mark.parametrize("policy", [DuplicatePolicy.OVERWRITE, DuplicatePolicy.NONE])
def test_an_overwrite_checks_the_stored_document_it_replaces(write, policy):
    with pytest.raises(velesdb.DimensionMismatchError, match=f"Expected {DIMENSION} dimensions"):
        write([AGAIN["other-length"], NEW], policy)

    assert _contents(write.store) == {"a": "a"}


def test_skip_in_a_metadata_only_collection_does_not_check_a_stored_row(make_store):
    make_store("vectors").create_metadata_collection("rows")
    store = make_store("rows")
    store.write_documents([Document(id="a", content="a")])

    again = Document(id="a", content="again", embedding=GOOD)
    assert store.write_documents([again, Document(id="b", content="b")], policy=DuplicatePolicy.SKIP) == 1
    with pytest.raises(ValueError, match=r"\['c'\]"):
        store.write_documents([again, Document(id="c", content="c", embedding=GOOD)], policy=DuplicatePolicy.SKIP)

    assert _contents(store) == {"a": "a", "b": "b"}
