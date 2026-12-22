"""A node's metadata is stored whole, and cannot overwrite the store's fields.

Before: only ``str``/``int``/``float``/``bool`` metadata values were
stored — a list of tags, a nested dict or a ``None`` vanished without a
word — and a metadata key named ``text`` or ``node_id`` replaced the node's
own text or id in the payload. Nodes after the first that had no embedding
were skipped silently.
"""

from __future__ import annotations

import pytest
from llama_index.core.schema import NodeRelationship, RelatedNodeInfo, TextNode

from conftest import embed, text_node

WHOLE = {
    "lang": "en",
    "year": 2024,
    "tags": ["a", "b"],
    "nested": {"k": [1, {"z": None}]},
    "missing": None,
}

WRITES = {
    "add": lambda s, nodes: s.add(nodes),
    "add_bulk": lambda s, nodes: s.add_bulk(nodes),
    "stream_insert": lambda s, nodes: s.stream_insert(nodes),
    "add_streaming": lambda s, nodes: s.add_streaming(nodes),
}


@pytest.mark.parametrize("name", ["add", "add_bulk"])
def test_metadata_is_stored_and_returned_whole(make_store, name):
    store = make_store()
    WRITES[name](store, [text_node("n1", "the text", **WHOLE)])

    assert store.get_nodes(["n1"])[0].metadata == WHOLE


@pytest.mark.parametrize("name", sorted(WRITES))
@pytest.mark.parametrize("key", ["text", "node_id", "ref_doc_id"])
def test_a_metadata_key_named_like_a_payload_field_is_refused(make_store, name, key):
    store = make_store()

    with pytest.raises(ValueError, match=f"Metadata key '{key}' is a payload field"):
        WRITES[name](store, [
            TextNode(
                id_="n1", text="the text", embedding=embed("the text"),
                metadata={key: "a metadata value", "lang": "en"},
            )
        ])

    assert store.client.list_collections() == []


def test_a_node_read_back_can_be_written_again(make_store):
    store = make_store()
    node = text_node("chunk-1", "the text", lang="en")
    node.relationships[NodeRelationship.SOURCE] = RelatedNodeInfo(node_id="doc-1")
    store.add([node])

    (read,) = store.get_nodes(["chunk-1"])
    read.embedding = embed("the text")
    store.add([read])

    assert read.ref_doc_id == "doc-1"
    assert read.metadata == {"lang": "en"}
    assert [n.text for n in store.get_nodes(["chunk-1"])] == ["the text"]


@pytest.mark.parametrize("name", ["add", "add_bulk"])
def test_a_node_without_an_embedding_is_refused_wherever_it_is(make_store, name):
    store = make_store()
    nodes = [text_node("n1"), TextNode(id_="n2", text="no vector"), text_node("n3")]

    with pytest.raises(ValueError, match=r"Node at index 1 \(id='n2'\) has no embedding"):
        WRITES[name](store, nodes)

    assert store.client.list_collections() == []

