"""Two stores on one path in one process share one database handle.

Before: each store opened its own ``velesdb.Database``, and the engine
admits one per directory. An indexing pipeline and a query pipeline loaded
from their own serialised stores, or a store per collection, failed on the
second store with ``[VELES-031] Database is already opened by another
process``.
"""

from __future__ import annotations

import inspect

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack import Document, Pipeline  # noqa: E402
from haystack.components.writers import DocumentWriter  # noqa: E402

from haystack_velesdb import VelesDBDocumentStore, VelesDBEmbeddingRetriever  # noqa: E402

from .conftest import embed  # noqa: E402

MODULES = ["haystack_velesdb.retriever", "haystack_velesdb.document_store"]


def _loads(text: str) -> Pipeline:
    """``Pipeline.loads`` as the README shows it: haystack-ai 3.x imports only
    the modules it is told to trust, 2.x takes no such argument."""
    if "allowed_modules" in inspect.signature(Pipeline.loads).parameters:
        return Pipeline.loads(text, allowed_modules=MODULES)
    return Pipeline.loads(text)


def test_an_indexing_and_a_query_pipeline_each_load_their_own_store(make_store):
    store = make_store()
    indexing = Pipeline()
    indexing.add_component("writer", DocumentWriter(document_store=store))
    querying = Pipeline()
    querying.add_component("retriever", VelesDBEmbeddingRetriever(document_store=store))

    loaded_indexing = _loads(indexing.dumps())
    loaded_querying = _loads(querying.dumps())
    document = Document(id="a", content="alpha", embedding=embed("alpha"))
    written = loaded_indexing.run({"writer": {"documents": [document]}})
    found = loaded_querying.run({"retriever": {"query_embedding": embed("alpha")}})

    assert written == {"writer": {"documents_written": 1}}
    assert [doc.id for doc in found["retriever"]["documents"]] == ["a"]
    assert store.count_documents() == 1, "the first store reads what the loaded one wrote"


def test_two_stores_built_by_from_dict_on_one_path_are_alive_together(make_store):
    first = make_store()
    second = VelesDBDocumentStore.from_dict(first.to_dict())

    first.write_documents([Document(id="a", content="alpha", embedding=embed("alpha"))])

    assert [doc.id for doc in second.filter_documents()] == ["a"]


def test_a_store_on_a_metadata_collection_the_first_store_created(make_store):
    """The README's ``create_metadata_collection`` then a store aimed at it."""
    vectors = make_store()
    vectors.create_metadata_collection("refs")

    references = make_store("refs")
    references.write_documents([Document(id="r1", content="a reference", meta={"kind": "ref"})])

    assert references.is_metadata_only()
    assert [doc.id for doc in references.filter_documents()] == ["r1"]
    assert vectors.count_documents() == 0
