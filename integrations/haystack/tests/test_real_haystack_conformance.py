"""Haystack's own ``DocumentStore`` conformance suite, run against this store.

``haystack.testing.document_store.DocumentStoreBaseTests`` is the contract
Haystack holds its stores to: counting, writing under each policy,
deleting, and every filter operator against its fixture documents. Three
adaptations, each for a documented property of the store and not for a
divergence:

- a vector collection stores a vector for every document (a document
  without an embedding is refused, see the README), and the suite writes
  documents without one: they get :data:`FILLER` on the way in, and a
  document read back with :data:`FILLER` is compared as written;
- embeddings are stored as float32, so they are compared to that precision;
- the store refuses a ``dataframe`` by name (it cannot keep one), and in
  haystack-ai 2.x the suite's fixture documents carry one: it is dropped on
  the way in and left out of the comparison. The tests that filter on it
  are expected failures there.

Every test of the suite that still fails here is listed in
:data:`EXPECTED_FAILURES` with its reason, as a strict expected failure:
a test that starts passing fails the suite until it is taken off the list,
and a new failure fails it as any test does.
"""

from __future__ import annotations

import dataclasses
from typing import Dict, List

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402
from haystack.document_stores.types import DuplicatePolicy  # noqa: E402
from haystack.testing.document_store import DocumentStoreBaseTests  # noqa: E402

from haystack_velesdb import VelesDBDocumentStore  # noqa: E402

#: The dimension of the suite's fixture embeddings.
DIMENSION = 768
#: The embedding a document written without one gets (see the module doc).
FILLER = [0.5] * DIMENSION

_DATA_TYPED = (
    "the reference refuses to order a stored number against a string "
    "(FilterError), a refusal that depends on the data; the store translates "
    "the filter before it reads any data, and the ordering selects nothing "
    "there: the README's 'Note on filters'"
)

_NO_DATAFRAME = (
    "the store does not keep a Document's dataframe (haystack-ai 2.x): a write "
    "with one is refused by name, so nothing can be filtered on it"
)
#: Whether the installed ``Document`` has a ``dataframe`` (haystack-ai 2.x).
HAS_DATAFRAME = "dataframe" in {field.name for field in dataclasses.fields(Document)}
_ORDERINGS = ("greater_than", "greater_than_equal", "less_than", "less_than_equal")

#: Test name -> why it fails here. Strict: an entry that passes fails the run.
EXPECTED_FAILURES: Dict[str, str] = {
    **{f"test_comparison_{ordering}_with_string": _DATA_TYPED for ordering in _ORDERINGS},
    **{
        f"test_comparison_{comparison}_with_dataframe": _NO_DATAFRAME
        for comparison in ("equal", "not_equal", *_ORDERINGS)
        if HAS_DATAFRAME
    },
}


def _filled(document):
    if not isinstance(document, Document):
        return document
    if HAS_DATAFRAME and document.dataframe is not None:
        document = dataclasses.replace(document, dataframe=None)
    if not document.embedding:
        document = dataclasses.replace(document, embedding=FILLER)
    return document


class _FilledStore(VelesDBDocumentStore):
    """The store, with :data:`FILLER` given to a document without an embedding."""

    def write_documents(self, documents, policy=DuplicatePolicy.NONE, sparse_vectors=None):
        if isinstance(documents, list):
            documents = [_filled(document) for document in documents]
        return super().write_documents(documents, policy=policy, sparse_vectors=sparse_vectors)


def _comparable(document: Document) -> Document:
    embedding = document.embedding
    if embedding == FILLER:
        embedding = None
    elif embedding is not None:
        embedding = [float(_as_float32(value)) for value in embedding]
    if HAS_DATAFRAME:
        document = dataclasses.replace(document, dataframe=None)
    return dataclasses.replace(document, embedding=embedding)


def _as_float32(value: float) -> float:
    import struct

    return struct.unpack("f", struct.pack("f", value))[0]


class TestHaystackConformance(DocumentStoreBaseTests):
    @pytest.fixture
    def document_store(self, tmp_path):
        return _FilledStore(path=str(tmp_path / "db"), embedding_dim=DIMENSION)

    @pytest.fixture(autouse=True)
    def _expected_failure(self, request):
        reason = EXPECTED_FAILURES.get(request.node.originalname)
        if reason is not None:
            request.node.add_marker(pytest.mark.xfail(reason=reason, strict=True))

    @staticmethod
    def assert_documents_are_equal(received: List[Document], expected: List[Document]):
        by_id = lambda document: document.id  # noqa: E731
        assert [_comparable(d) for d in sorted(received, key=by_id)] == [
            _comparable(d) for d in sorted(expected, key=by_id)
        ]

    def test_write_documents(self, document_store):
        """The default policy, ``NONE``, overwrites: the store's upsert."""
        first = Document(id="1", content="first")
        second = Document(id="1", content="second")

        assert document_store.write_documents([first]) == 1
        assert document_store.write_documents([second]) == 1
        self.assert_documents_are_equal(document_store.filter_documents(), [second])
