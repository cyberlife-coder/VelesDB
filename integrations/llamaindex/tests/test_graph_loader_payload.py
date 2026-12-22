"""``GraphLoader`` stores a node's metadata as the vector store does, in both modes.

Before: ``load_from_nodes`` kept only the scalar metadata of a node (a list,
a dict, a ``None`` vanished) and let a metadata key replace the loader's own
fields (``label``, ``node_id``, ``text_preview``); ``add_node`` let one
replace ``label``. And ``get_edges("")`` returned every edge in memory and
none on a native graph. Now the payload is :func:`velesdb_common.payload.merge_metadata`'s
— metadata whole, a key the loader writes refused — and ``""`` is a label
like any other, in both modes.
"""

from __future__ import annotations

import pytest
from llama_index.core.schema import TextNode

METADATA = {"tags": ["x", "y"], "nested": {"a": 1}, "none": None, "k": 1}


@pytest.fixture(params=["native", "memory"])
def loader(request, tmp_path):
    from llamaindex_velesdb import GraphLoader, VelesDBVectorStore

    store = VelesDBVectorStore(path=str(tmp_path), collection_name="docs")
    if request.param == "native":
        store._get_db().create_graph_collection("kg")
        return GraphLoader(store, graph_collection_name="kg")
    return GraphLoader(store)


def _payload(loader, node_id, label="DOCUMENT"):
    graph_id = loader._graph_node_id(node_id, label)
    if loader._native_graph is not None:
        payload = dict(loader._native_graph.get_node_payload(graph_id))
        payload.pop("_labels")
        return payload
    (point,) = loader._nodes_without_vector().get([graph_id])
    return point["payload"]


def test_a_nodes_metadata_is_stored_whole(loader):
    loader.load_from_nodes([TextNode(text="alpha", id_="n1", metadata=METADATA)])

    assert _payload(loader, "n1") == {
        "label": "DOCUMENT", "node_id": "n1", "text_preview": "alpha", **METADATA,
    }


@pytest.mark.parametrize("key", ["label", "node_id", "text_preview", "_labels"])
def test_a_metadata_key_the_loader_writes_is_refused_and_no_node_is_written(loader, key):
    nodes = [TextNode(text="first", id_="ok"), TextNode(text="b", id_="bad", metadata={key: "X"})]

    with pytest.raises(ValueError, match=key):
        loader.load_from_nodes(nodes)

    if loader._native_graph is not None:
        assert loader._graph_node_id("ok", "DOCUMENT") not in loader._native_graph
    else:
        assert loader._nodes_without_vector().get([loader._graph_node_id("ok", "DOCUMENT")]) == [None]


@pytest.mark.parametrize("key", ["label", "_labels"])
def test_add_node_refuses_a_metadata_key_the_loader_writes(loader, key):
    with pytest.raises(ValueError, match=key):
        loader.add_node(node_id=1, label="PERSON", metadata={key: "SPOOFED"})


def test_add_node_stores_its_metadata_whole(loader):
    loader.add_node(node_id=7, label="PERSON", metadata=METADATA)

    if loader._native_graph is not None:
        stored = dict(loader._native_graph.get_node_payload(7))
        assert stored.pop("_labels") == ["PERSON"]
    else:
        (point,) = loader._nodes_without_vector().get([7])
        stored = point["payload"]
    assert stored == {"label": "PERSON", **METADATA}


def test_an_empty_label_selects_no_edge_in_both_modes(loader):
    loader.add_node(node_id=1, label="P")
    loader.add_node(node_id=2, label="P")
    loader.add_edge(edge_id=10, source=1, target=2, label="KNOWS")

    assert loader.get_edges("") == []
    assert len(loader.get_edges()) == 1
