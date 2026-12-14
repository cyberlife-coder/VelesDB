"""A metadata-only collection stores no vector: a document that carries one is refused.

The 8.2.0 binding's ``upsert_metadata`` took a row with a vector and dropped
the vector, so an embedded document written to a metadata-only collection
lost its embedding without a word; the tree binding refuses the row. The
store refuses it itself now, before anything is written, with one error on
both bindings.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document, SparseEmbedding  # noqa: E402

ROW = Document(id="row", content="a row", meta={"k": 1})
EMBEDDED = Document(id="embedded", content="has a vector", embedding=[1.0, 0.0, 0.0, 0.0])
SPARSE = Document(id="sparse", content="has a sparse vector",
                  sparse_embedding=SparseEmbedding(indices=[1], values=[1.0]))


@pytest.fixture
def rows(make_store):
    make_store("vectors").create_metadata_collection("rows")
    store = make_store("rows")
    assert store.is_metadata_only()
    store.write_documents([ROW])
    return store


WRITES = {
    "write_documents": lambda store, docs, **kw: store.write_documents(docs, **kw),
    "write_documents_streaming": lambda store, docs, **kw: store.write_documents_streaming(docs, **kw),
    "stream_insert": lambda store, docs, **kw: store.stream_insert(docs, **kw),
}


@pytest.mark.parametrize("write", WRITES)
@pytest.mark.parametrize(
    ("document", "kwargs"),
    [
        (EMBEDDED, {}),
        (SPARSE, {}),
        (Document(id="given", content="sparse given aside"), {"sparse_vectors": [{1: 1.0}]}),
    ],
    ids=["embedding", "sparse_embedding", "sparse_vectors"],
)
def test_a_document_with_a_vector_is_refused_and_nothing_is_written(rows, write, document, kwargs):
    with pytest.raises(ValueError, match=rf"metadata-only collection 'rows'.*\['{document.id}'\]"):
        batch = [document] if kwargs else [Document(id="other", content="no vector"), document]
        WRITES[write](rows, batch, **kwargs)

    assert sorted(doc.id for doc in rows.filter_documents()) == ["row"]


def test_a_document_without_a_vector_is_written(rows):
    assert rows.write_documents([Document(id="plain", content="no vector")]) == 1

    assert sorted(doc.id for doc in rows.filter_documents()) == ["plain", "row"]
