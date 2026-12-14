"""A ``sparse_embedding`` is read back when the binding returns it (review r2 L1).

The ``velesdb`` binding (8.2.0 and the tree build) returns no sparse vector
from ``get``, ``scroll`` or a search: a document's ``sparse_embedding`` is
written to the sparse index and searched, but comes back as ``None``. The
README and the CHANGELOG say so. The store reads it as soon as a point
carries one (``sparse_vector``, the key a write sends), so a binding that
returns it needs no change here.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document, SparseEmbedding  # noqa: E402

from velesdb_common.ids import point_id  # noqa: E402

from .conftest import DIMENSION  # noqa: E402

EMBEDDING = [0.5] * DIMENSION


def _fields(sparse):
    """``SparseEmbedding`` has no ``__eq__`` at the haystack-ai floor (2.0.1):
    ``==`` compares identity there, so its fields are compared."""
    return None if sparse is None else sparse.to_dict()


def _point(**extra):
    return {"id": point_id("a"), "payload": {"_doc_id": "a", "content": "x"}, "score": 1.0, **extra}


def test_a_flat_sparse_vector_on_a_point_is_the_document_s_sparse_embedding():
    from haystack_velesdb.document_fields import sparse_embedding_from_point

    sparse = sparse_embedding_from_point({"sparse_vector": {5: 2.0, 1: 0.5}})

    assert (sparse.indices, sparse.values) == ([1, 5], [0.5, 2.0])


@pytest.mark.parametrize(
    "point",
    [{}, {"sparse_vector": None}, {"sparse_vector": {}}, {"sparse_vector": {"bge_m3": {1: 1.0}}}],
    ids=["absent", "null", "empty", "named-index"],
)
def test_no_default_sparse_vector_is_no_sparse_embedding(point):
    """A named index is not the document's ``sparse_embedding``: that one is
    written to the default index."""
    from haystack_velesdb.document_fields import sparse_embedding_from_point

    assert sparse_embedding_from_point(point) is None


def test_a_scrolled_point_with_a_sparse_vector_gives_the_document_its_sparse_embedding():
    from haystack_velesdb.document_store import _result_to_doc

    doc = _result_to_doc(_point(sparse_vector={3: 1.0}))

    assert _fields(doc.sparse_embedding) == {"indices": [3], "values": [1.0]}


def test_a_fetched_point_with_a_sparse_vector_fills_the_sparse_embedding():
    from haystack_velesdb.document_fields import fill_embeddings

    class _Collection:
        def get(self, ids):
            return [{"id": ids[0], "vector": EMBEDDING, "sparse_vector": {3: 1.0}}]

    (doc,) = fill_embeddings(_Collection(), [Document(id="a", content="x")])

    assert doc.embedding == EMBEDDING
    assert _fields(doc.sparse_embedding) == {"indices": [3], "values": [1.0]}


def test_what_this_binding_returns_is_what_the_document_carries(make_store):
    """On today's bindings ``None``; on one that returns it, the written one."""
    store = make_store()
    written = SparseEmbedding(indices=[1, 5], values=[0.5, 2.0])
    store.write_documents([Document(id="a", content="x", embedding=EMBEDDING, sparse_embedding=written)])
    (stored,) = store._open_existing_collection().get([point_id("a")])

    (back,) = store.filter_documents()

    expected = written if stored.get("sparse_vector") else None
    assert _fields(back.sparse_embedding) == _fields(expected)
