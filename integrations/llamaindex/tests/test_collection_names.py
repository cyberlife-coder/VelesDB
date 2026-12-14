"""A collection name the engine admits works on every path of the store.

Before: ``delete(ref_doc_id)`` and ``contains_text_search`` wrote the
collection's name bare into a VelesQL statement. The engine admits hyphens
and leading digits in a collection name and VelesQL words as names; the
grammar does not admit them as bare identifiers, so on a collection called
``my-docs`` the standard ``VectorStoreIndex`` paths that delete by source
document — ``delete_ref_doc``, ``refresh_ref_docs``, ``update_ref_doc``,
``adelete`` — raised a parse error.
"""

from __future__ import annotations

import asyncio

import pytest
from llama_index.core import Document, StorageContext, VectorStoreIndex
from llama_index.core.embeddings import MockEmbedding
from llama_index.core.node_parser import SentenceSplitter

NAMES = ["my-docs", "9lives", "select", "order"]


def _index(store):
    documents = [
        Document(text="Alpha beta gamma. " * 12, id_="docA", metadata={"k": "a"}),
        Document(text="Delta epsilon zeta. " * 12, id_="docB", metadata={"k": "b"}),
    ]
    return VectorStoreIndex.from_documents(
        documents,
        storage_context=StorageContext.from_defaults(vector_store=store),
        embed_model=MockEmbedding(embed_dim=8),
        transformations=[SentenceSplitter(chunk_size=32, chunk_overlap=0)],
    )


def _nodes(store):
    nodes, _cursor = store.scroll(batch_size=1000)
    return nodes


def _sources(store):
    return sorted({node.ref_doc_id for node in _nodes(store)})


@pytest.mark.parametrize("name", NAMES)
def test_deleting_a_source_document_works_whatever_the_collection_is_called(make_store, name):
    store = make_store(name)
    index = _index(store)
    assert _sources(store) == ["docA", "docB"]

    index.delete_ref_doc("docA", delete_from_docstore=True)

    assert _sources(store) == ["docB"]


def test_refreshing_and_updating_a_source_document_work_on_a_hyphenated_collection(make_store):
    store = make_store("my-docs")
    index = _index(store)

    index.refresh_ref_docs([Document(text="Alpha CHANGED. " * 12, id_="docA", metadata={"k": "a"})])
    index.update_ref_doc(Document(text="Delta CHANGED. " * 12, id_="docB", metadata={"k": "b"}))

    texts = {node.ref_doc_id: node.text for node in _nodes(store)}
    assert "CHANGED" in texts["docA"] and "CHANGED" in texts["docB"]


def test_the_async_delete_works_on_a_hyphenated_collection(make_store):
    store = make_store("my-docs")
    _index(store)

    asyncio.run(store.adelete("docB"))

    assert _sources(store) == ["docA"]


@pytest.mark.parametrize("name", NAMES)
def test_contains_text_search_works_whatever_the_collection_is_called(make_store, name):
    store = make_store(name)
    _index(store)

    found = store.contains_text_search(name, "text", "Delta")

    assert found.ids and all("Delta" in node.text for node in found.nodes)


def test_contains_text_search_reads_a_column_named_like_a_velesql_word(make_store):
    store = make_store("my-docs")
    from conftest import text_node

    store.add([text_node("n1", "first", order="alpha beta"), text_node("n2", "second", order="gamma")])

    assert store.contains_text_search("my-docs", "order", "beta").ids == ["n1"]
