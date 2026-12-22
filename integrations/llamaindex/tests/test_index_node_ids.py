"""A ``VectorStoreIndex`` retrieves every node it stored, text nodes included.

``VectorStoreIndex.as_retriever()`` passes ``node_ids=list(nodes_dict.values())``
to every query. For a store that keeps the text (``stores_text=True``),
LlamaIndex records in ``nodes_dict`` only the nodes it must keep itself — an
``IndexNode``, an ``ImageNode`` — so the list is partial by construction.
The store restricted each query to it: a mixed index retrieved its
``IndexNode`` alone, and a ``RecursiveRetriever`` over a table summary never
saw a text node. ``node_ids`` is not a restriction for this store, as for
LlamaIndex's other text-storing stores; ``doc_ids`` and a filter on
``node_id`` restrict a query.
"""

from __future__ import annotations

import pytest
from llama_index.core import StorageContext, VectorStoreIndex
from llama_index.core.embeddings.mock_embed_model import MockEmbedding
from llama_index.core.retrievers import RecursiveRetriever
from llama_index.core.schema import IndexNode, TextNode
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)

from conftest import DIMENSION, embed, text_node


def _index(store, nodes):
    return VectorStoreIndex(
        nodes,
        storage_context=StorageContext.from_defaults(vector_store=store),
        embed_model=MockEmbedding(embed_dim=DIMENSION),
    )


def _mixed():
    return [
        TextNode(id_="t1", text="plain text one"),
        TextNode(id_="t2", text="plain text two"),
        IndexNode(id_="tbl", text="summary of a table", index_id="table_node"),
    ]


def test_a_mixed_index_retrieves_its_text_nodes(make_store):
    index = _index(make_store(), _mixed())

    found = index.as_retriever(similarity_top_k=5).retrieve("text")

    assert sorted(hit.node.node_id for hit in found) == ["t1", "t2", "tbl"]


def test_a_recursive_retriever_over_a_table_summary_reaches_the_text(make_store):
    index = _index(make_store(), _mixed())
    retriever = RecursiveRetriever(
        "vector",
        retriever_dict={"vector": index.as_retriever(similarity_top_k=3)},
        node_dict={"table_node": TextNode(id_="table_node", text="the table")},
    )

    found = sorted(hit.node.node_id for hit in retriever.retrieve("text"))

    assert found == ["t1", "t2", "table_node"]


def test_node_ids_do_not_restrict_a_query(make_store):
    store = make_store()
    store.add([text_node(key) for key in ("a", "b", "c")])

    result = store.query(
        VectorStoreQuery(query_embedding=embed("a"), similarity_top_k=5, node_ids=["a"])
    )

    assert sorted(result.ids) == ["a", "b", "c"]


def test_a_filter_on_node_id_restricts_a_query(make_store):
    store = make_store()
    store.add([text_node(key) for key in ("a", "b", "c")])
    by_id = MetadataFilters(
        filters=[MetadataFilter(key="node_id", operator=FilterOperator.IN, value=["b", "c"])]
    )

    result = store.query(
        VectorStoreQuery(query_embedding=embed("a"), similarity_top_k=5, filters=by_id)
    )

    assert sorted(result.ids) == ["b", "c"]


@pytest.mark.parametrize("node_ids", [["a"], ["777"]])
def test_node_ids_in_a_batch_do_not_restrict_either(make_store, node_ids):
    store = make_store()
    store.add([text_node(key) for key in ("a", "b")])

    (result,) = store.batch_query(
        [VectorStoreQuery(query_embedding=embed("a"), similarity_top_k=5, node_ids=node_ids)]
    )

    assert sorted(result.ids) == ["a", "b"]
