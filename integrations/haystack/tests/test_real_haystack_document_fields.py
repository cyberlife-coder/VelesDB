"""What a ``Document`` carries is written or refused by name.

Before: ``write_documents`` kept the id, the content, the meta and the dense
embedding. A ``sparse_embedding`` and a ``blob`` were written as if absent,
and no read returned an embedding — ``filter_documents`` gave back documents
that were not the ones written. Now the sparse embedding goes to the sparse
index, the blob round-trips, a field the store cannot keep is refused by
name, and the embedding comes back where Haystack's own stores return it.
The sparse embedding is not read back: no binding returns it yet
(``test_real_haystack_sparse_read.py``).
"""

from __future__ import annotations

import dataclasses

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import ByteStream, Document  # noqa: E402

from .conftest import DIMENSION  # noqa: E402

# Exactly representable in float32, the engine's storage: equality holds.
EMBEDDING = [0.5, 0.25, 1.0, 0.0, 0.125, 0.75, 0.5, 0.0625]
OTHER = [0.0, 1.0, 0.0, 0.5, 0.0, 0.0, 0.25, 0.0]
assert len(EMBEDDING) == len(OTHER) == DIMENSION


def _fields():
    return {field.name for field in dataclasses.fields(Document)}


def _sparse(indices, values):
    from haystack.dataclasses import SparseEmbedding

    return SparseEmbedding(indices=indices, values=values)


def test_a_blob_round_trips(make_store):
    store = make_store()
    blob = ByteStream(data=b"\x00\xffbinary", mime_type="application/octet-stream", meta={"page": 2})
    store.write_documents([Document(id="b", content="with a blob", blob=blob, embedding=EMBEDDING)])

    (back,) = store.filter_documents()

    assert back.blob is not None
    assert (back.blob.data, back.blob.mime_type, back.blob.meta) == (blob.data, blob.mime_type, blob.meta)
    assert back.meta == {}


def test_filter_documents_returns_the_documents_written(make_store):
    store = make_store()
    written = [
        Document(id="a", content="alpha", meta={"lang": "en"}, embedding=EMBEDDING),
        Document(id="b", content="beta", meta={"lang": "fr"}, embedding=OTHER),
    ]
    store.write_documents(written)

    assert sorted(store.filter_documents(), key=lambda d: d.id) == written


def test_embedding_retrieval_returns_the_embedding_when_asked(make_store):
    store = make_store()
    store.write_documents([Document(id="a", content="alpha", embedding=EMBEDDING)])

    (plain,) = store.embedding_retrieval(EMBEDDING, top_k=1)
    (full,) = store.embedding_retrieval(EMBEDDING, top_k=1, return_embedding=True)

    assert plain.embedding is None
    assert full.embedding == EMBEDDING


def test_a_fused_retrieval_returns_the_embedding_when_asked(make_store):
    store = make_store()
    store.write_documents([Document(id="a", content="alpha", embedding=EMBEDDING)])

    (plain,) = store.embedding_retrieval(EMBEDDING, top_k=1, fusion="rrf")
    (full,) = store.embedding_retrieval(EMBEDDING, top_k=1, fusion="rrf", return_embedding=True)

    assert plain.embedding is None
    assert full.embedding == EMBEDDING


def test_a_blob_without_a_mime_type_round_trips(make_store):
    store = make_store()
    store.write_documents([Document(id="b", blob=ByteStream(data=b""), embedding=EMBEDDING)])

    (back,) = store.filter_documents()

    assert (back.blob.data, back.blob.mime_type, back.blob.meta) == (b"", None, {})


def test_the_retriever_component_passes_return_embedding(make_store):
    from haystack_velesdb import VelesDBEmbeddingRetriever

    store = make_store()
    store.write_documents([Document(id="a", content="alpha", embedding=EMBEDDING)])
    retriever = VelesDBEmbeddingRetriever(document_store=store, return_embedding=True)

    (found,) = retriever.run(query_embedding=EMBEDDING, top_k=1)["documents"]

    assert found.embedding == EMBEDDING
    assert retriever.to_dict()["init_parameters"]["return_embedding"] is True


def test_a_sparse_embedding_is_written_to_the_sparse_index(make_store):
    import velesdb
    from velesdb_common.ids import point_id

    store = make_store()
    store.write_documents([
        Document(id="s", content="sparse", embedding=EMBEDDING, sparse_embedding=_sparse([3, 7], [1.0, 0.5])),
        Document(id="d", content="dense only", embedding=OTHER),
    ])

    hits = store._open_existing_collection().search_request(
        velesdb.SearchOptions(sparse_vector={7: 1.0}, k=5)
    )

    assert [hit["id"] for hit in hits] == [point_id("s")]


def test_a_sparse_embedding_and_a_sparse_vector_for_one_document_are_refused(make_store):
    store = make_store()
    document = Document(id="s", content="sparse", embedding=EMBEDDING, sparse_embedding=_sparse([3], [1.0]))

    with pytest.raises(ValueError, match="'s'.*sparse_embedding.*sparse_vectors"):
        store.write_documents([document], sparse_vectors=[{4: 1.0}])

    assert store.count_documents() == 0


@pytest.mark.parametrize("field", ["dataframe", "multivector_embedding"])
def test_a_field_the_store_cannot_keep_is_refused_by_name(make_store, field):
    if field not in _fields():
        assert field in ("dataframe", "multivector_embedding")
        return
    value = [[0.5, 0.25]] if field == "multivector_embedding" else _dataframe()
    store = make_store()
    document = Document(id="x", content="x", embedding=EMBEDDING, **{field: value})

    with pytest.raises(ValueError, match=f"'x'.*{field}"):
        store.write_documents([document])

    assert store.count_documents() == 0


def _dataframe():
    import pandas

    return pandas.DataFrame({"a": [1]})


def test_the_blob_field_is_reserved_in_meta(make_store):
    store = make_store()

    with pytest.raises(ValueError, match="_blob"):
        store.write_documents([Document(id="m", content="m", meta={"_blob": 1}, embedding=EMBEDDING)])
