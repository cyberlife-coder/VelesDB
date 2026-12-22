"""A graph loader does not turn a refused edge, or a graph it cannot open, into nothing.

Before: ``add_edge`` logged any failure of the native graph and returned,
leaving the refused edge in an in-memory list; ``get_edges`` answered from
that list when the graph could not be read; ``load_from_nodes`` logged an
edge it could not write and left it out of the count; and a
``graph_collection_name`` that names no graph collection — a typo, a vector
collection — silently sent every edge to a process-local store, lost at exit.
Node writes in the same class already raised.
"""

from __future__ import annotations

from unittest.mock import MagicMock

import pytest
import velesdb
from llama_index.core.schema import NodeRelationship, RelatedNodeInfo, TextNode

from llamaindex_velesdb import GraphLoader

KNOWS = {"edge_id": 1, "source": 1, "target": 2, "label": "KNOWS"}


@pytest.fixture
def store(make_store):
    built = make_store()
    built.client.create_graph_collection("kg")
    return built


@pytest.fixture
def loader(store):
    built = GraphLoader(store, graph_collection_name="kg")
    for node_id in (1, 2, 3):
        built.add_node(node_id=node_id, label="PERSON")
    return built


def _triples(edges):
    return sorted((e["id"], e["source"], e["target"], e["label"]) for e in edges)


# ---------------------------------------------------------------------------
# the graph collection the caller named
# ---------------------------------------------------------------------------


def test_a_graph_collection_name_that_does_not_exist_is_refused(make_store):
    with pytest.raises(ValueError, match="Graph collection 'typo_kg' does not exist"):
        GraphLoader(make_store(), graph_collection_name="typo_kg")


def test_the_name_of_a_vector_collection_is_refused(make_store):
    built = make_store()
    built.add([TextNode(text="a", id_="a", embedding=[1.0, 0.0])])

    with pytest.raises(ValueError, match="Graph collection 'docs' does not exist"):
        GraphLoader(built, graph_collection_name="docs")


def test_a_store_without_a_database_cannot_name_a_graph_collection():
    with pytest.raises(ValueError, match="exposes no database"):
        GraphLoader(MagicMock(spec=[]), graph_collection_name="kg")


def test_a_database_that_fails_to_open_the_graph_raises_its_error():
    broken = MagicMock()
    broken._get_db.return_value.get_graph_collection.side_effect = RuntimeError("corrupt manifest")

    with pytest.raises(RuntimeError, match="corrupt manifest"):
        GraphLoader(broken, graph_collection_name="kg")


def test_a_binding_that_fails_to_import_is_not_reported_as_absent():
    broken = MagicMock()
    broken._get_db.side_effect = ImportError("libvelesdb.so: undefined symbol")

    with pytest.raises(ImportError, match="undefined symbol"):
        GraphLoader(broken, graph_collection_name="kg")


def test_without_a_name_the_edges_stay_in_memory(make_store):
    built = GraphLoader(make_store())
    built.add_edge(**KNOWS)

    assert built._native_graph is None
    assert _triples(built.get_edges()) == [(1, 1, 2, "KNOWS")]


# ---------------------------------------------------------------------------
# add_edge
# ---------------------------------------------------------------------------

REFUSED = {
    "an empty label": ({**KNOWS, "edge_id": 7, "label": ""}, ValueError, "VELES-021"),
    "a negative id": ({**KNOWS, "edge_id": -5}, OverflowError, "negative"),
    "a missing endpoint": ({**KNOWS, "edge_id": 9, "target": 99}, KeyError, "99"),
}


@pytest.mark.parametrize("case", sorted(REFUSED))
def test_an_edge_the_graph_refuses_raises_and_is_not_kept(loader, case):
    edge, error, message = REFUSED[case]
    loader.add_edge(**KNOWS)

    with pytest.raises(error, match=message):
        loader.add_edge(**edge)

    assert _triples(loader.get_edges()) == [(1, 1, 2, "KNOWS")]
    assert loader._edges == []


@pytest.mark.parametrize(
    "other",
    [
        {**KNOWS, "source": 2, "target": 1},
        {**KNOWS, "label": "LIKES"},
        {**KNOWS, "metadata": {"since": 2024}},
    ],
)
def test_another_edge_under_an_id_in_use_raises(loader, other):
    loader.add_edge(**KNOWS)

    with pytest.raises(velesdb.EdgeExistsError):
        loader.add_edge(**other)

    assert _triples(loader.get_edges()) == [(1, 1, 2, "KNOWS")]


def test_the_identical_edge_added_again_is_not_an_error(loader):
    loader.add_edge(**KNOWS, metadata={"since": 2024})
    loader.add_edge(**KNOWS, metadata={"since": 2024})

    assert _triples(loader.get_edges()) == [(1, 1, 2, "KNOWS")]


def test_in_memory_edges_follow_the_same_rule(make_store):
    built = GraphLoader(make_store())
    built.add_edge(**KNOWS)
    built.add_edge(**KNOWS)

    with pytest.raises(ValueError, match="VELES-021"):
        built.add_edge(edge_id=7, source=1, target=2, label="")
    with pytest.raises(velesdb.EdgeExistsError):
        built.add_edge(**{**KNOWS, "label": "LIKES"})

    assert _triples(built.get_edges()) == [(1, 1, 2, "KNOWS")]


# ---------------------------------------------------------------------------
# get_edges
# ---------------------------------------------------------------------------


def test_a_graph_that_cannot_be_read_raises(loader):
    loader.add_edge(**KNOWS)
    native = MagicMock()
    native.get_edges.side_effect = RuntimeError("native graph offline")
    loader._native_graph = native

    with pytest.raises(RuntimeError, match="native graph offline"):
        loader.get_edges()


def test_edges_persist_through_the_graph_not_the_loader(store, loader):
    loader.add_edge(**KNOWS)

    assert _triples(GraphLoader(store, graph_collection_name="kg").get_edges()) == [
        (1, 1, 2, "KNOWS")
    ]


# ---------------------------------------------------------------------------
# load_from_nodes
# ---------------------------------------------------------------------------


def _linked():
    first = TextNode(text="a", id_="a")
    second = TextNode(text="b", id_="b")
    first.relationships[NodeRelationship.NEXT] = RelatedNodeInfo(node_id="b")
    return [first, second]


def test_a_relationship_edge_that_fails_to_write_raises(store):
    built = GraphLoader(store, graph_collection_name="kg")
    native = MagicMock(wraps=built._native_graph)
    native.has_embeddings = False
    native.has_edge.return_value = False
    native.add_edge.side_effect = RuntimeError("disk full")
    native.__contains__ = lambda self, node_id: True
    built._native_graph = native

    with pytest.raises(RuntimeError, match="disk full"):
        built.load_from_nodes(_linked(), extract_relations=True)


def test_a_node_write_the_store_refuses_raises(make_store):
    built = GraphLoader(make_store())
    refusing = MagicMock()
    refusing.upsert_metadata.side_effect = ValueError("[VELES-016] payload without a vector")
    built._node_collection = refusing

    with pytest.raises(ValueError, match="VELES-016"):
        built.load_from_nodes(_linked())
