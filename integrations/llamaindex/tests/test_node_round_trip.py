"""A node read back from the store is the node written, as LlamaIndex stores it.

The store kept the text, the node id, the source document and the metadata,
and rebuilt every node as a ``TextNode`` from them: an ``IndexNode`` lost its
``index_id``, a node its PREVIOUS/NEXT/PARENT relationships, its character
offsets, its ``excluded_*_metadata_keys`` and its template — so recursive
retrieval and the prev/next postprocessors stopped working on nodes read
back. The node is now stored with the framework's own serialisation
(``node_to_metadata_dict``) and read with ``metadata_dict_to_node``.
"""

from __future__ import annotations

import pytest
from llama_index.core.schema import (
    Document,
    IndexNode,
    NodeRelationship,
    RelatedNodeInfo,
    TextNode,
)
from llama_index.core.vector_stores.types import VectorStoreQuery
from llama_index.core.vector_stores.utils import metadata_dict_to_node, node_to_metadata_dict

from conftest import embed


def _framework_round_trip(node):
    """What LlamaIndex's own serialisation gives back for ``node``."""
    return metadata_dict_to_node(node_to_metadata_dict(node, remove_text=True), text=node.get_content())


def _comparable(node):
    dumped = node.model_dump(mode="json")
    dumped["embedding"] = None
    return type(node).__name__, dumped


def _rich_node():
    node = TextNode(
        text="hello world",
        id_="tn",
        embedding=embed("hello world"),
        start_char_idx=3,
        end_char_idx=14,
        excluded_llm_metadata_keys=["secret"],
        excluded_embed_metadata_keys=["secret", "lang"],
        metadata={"secret": "s", "lang": "en"},
        metadata_template="{key}=>{value}",
        text_template="{metadata_str}\n--\n{content}",
    )
    node.relationships[NodeRelationship.SOURCE] = RelatedNodeInfo(node_id="D", metadata={"file": "f.txt"})
    node.relationships[NodeRelationship.PREVIOUS] = RelatedNodeInfo(node_id="tn0")
    node.relationships[NodeRelationship.NEXT] = RelatedNodeInfo(node_id="tn2")
    node.relationships[NodeRelationship.PARENT] = RelatedNodeInfo(node_id="par")
    return node


def _nodes():
    return [
        _rich_node(),
        IndexNode(text="an index", id_="ix", index_id="target-index", embedding=embed("an index")),
        Document(text="a document", id_="docnode", embedding=embed("a document"), metadata={"k": 1}),
    ]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add(_nodes())
    return built


def test_get_nodes_returns_what_the_framework_round_trip_returns(store):
    expected = {n.node_id: _comparable(_framework_round_trip(n)) for n in _nodes()}

    back = {n.node_id: _comparable(n) for n in store.get_nodes(["tn", "ix", "docnode"])}

    assert back == expected


def test_a_query_returns_the_same_nodes(store):
    found = store.query(
        VectorStoreQuery(query_embedding=embed("hello world"), similarity_top_k=3)
    )
    expected = {n.node_id: _comparable(_framework_round_trip(n)) for n in _nodes()}

    assert {n.node_id: _comparable(n) for n in found.nodes} == expected


def test_what_the_review_saw_lost_is_kept(store):
    (index_node,) = store.get_nodes(["ix"])
    (rich,) = store.get_nodes(["tn"])

    assert isinstance(index_node, IndexNode) and index_node.index_id == "target-index"
    assert (rich.start_char_idx, rich.end_char_idx) == (3, 14)
    assert rich.excluded_llm_metadata_keys == ["secret"]
    assert rich.metadata_template == "{key}=>{value}"
    assert {kind: info.node_id for kind, info in rich.relationships.items()} == {
        NodeRelationship.SOURCE: "D",
        NodeRelationship.PREVIOUS: "tn0",
        NodeRelationship.NEXT: "tn2",
        NodeRelationship.PARENT: "par",
    }
    assert rich.relationships[NodeRelationship.SOURCE].metadata == {"file": "f.txt"}
    assert rich.ref_doc_id == "D"


def test_a_node_read_back_can_be_written_again(store):
    (rich,) = store.get_nodes(["tn"])
    rich.embedding = embed("hello world")

    assert store.add([rich]) == ["tn"]
    assert _comparable(store.get_nodes(["tn"])[0]) == _comparable(_framework_round_trip(_rich_node()))


def test_doc_id_and_document_id_stay_the_caller_s_metadata(make_store):
    """The framework writes them for other stores; this store does not."""
    store = make_store()
    node = TextNode(text="x", id_="x", embedding=embed("x"), metadata={"doc_id": "d", "document_id": "e"})
    store.add([node])

    assert store.get_nodes(["x"])[0].metadata == {"doc_id": "d", "document_id": "e"}


def test_metadata_stays_filterable_at_the_top_of_the_payload(store):
    from llama_index.core.vector_stores.types import MetadataFilter, MetadataFilters

    found = store.get_nodes(filters=MetadataFilters(filters=[MetadataFilter(key="lang", value="en")]))

    assert [n.node_id for n in found] == ["tn"]


def test_a_point_written_by_an_earlier_version_still_reads(make_store):
    """No ``_node_content``: the node is rebuilt from text, id, source and metadata."""
    from velesdb_common.ids import point_id

    store = make_store(collection_name="legacy")
    store.add([TextNode(text="seed", id_="seed", embedding=embed("seed"))])
    collection = store._open_existing_collection()
    collection.upsert([
        {
            "id": point_id("old-node"),
            "vector": embed("old"),
            "payload": {"text": "old", "node_id": "old-node", "ref_doc_id": "D", "lang": "en"},
        }
    ])

    (old,) = store.get_nodes(["old-node"])
    assert (type(old), old.node_id, old.text, old.metadata, old.ref_doc_id) == (
        TextNode, "old-node", "old", {"lang": "en"}, "D",
    )


@pytest.mark.parametrize("key", ["_node_content", "_node_type", "ref_doc_id"])
def test_a_metadata_key_the_framework_owns_is_refused(make_store, key):
    store = make_store()
    node = TextNode(text="x", id_="x", embedding=embed("x"), metadata={key: "mine"})

    with pytest.raises(ValueError, match=key):
        store.add([node])
