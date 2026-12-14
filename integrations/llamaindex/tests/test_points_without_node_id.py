"""A point written outside the store has one node id, on every path.

Before: a point without a ``node_id`` payload field (the binding's
``upsert``, a REST client, a migration) was read back as node id
``str(point id)`` and ``get_nodes(["777"])`` found it, but
``query(node_ids=["777"])``, ``get_nodes(ids, filters)`` and
``delete_nodes(ids, filters)`` selected on the payload field and found
nothing — the same id, two answers (review L9). The engine's filter has no
point-id field, so a selection that goes through a filter is refused there
instead of answering "nothing".
"""

from __future__ import annotations

import pytest
from llama_index.core.vector_stores.types import (
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)

from conftest import embed, text_node

ANY_GROUP = MetadataFilters(filters=[MetadataFilter(key="group", value="x")])


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node("a", "alpha", group="x")])
    raw = built._get_db().get_collection("docs")
    raw.upsert([{"id": 777, "vector": embed("raw"), "payload": {"text": "raw", "group": "x"}}])
    return built


def test_the_point_reads_under_its_point_id(store):
    assert [n.node_id for n in store.get_nodes(["777"])] == ["777"]


def test_ids_alone_reach_it(store):
    store.delete_nodes(["777"])

    assert store.get_nodes(["777"]) == []


@pytest.mark.parametrize(
    "call",
    [
        lambda s: s.query(VectorStoreQuery(query_embedding=embed("raw"), similarity_top_k=5, node_ids=["777"])),
        lambda s: s.get_nodes(["777"], filters=ANY_GROUP),
        lambda s: s.delete_nodes(["777"], filters=ANY_GROUP),
    ],
    ids=["query", "get_nodes", "delete_nodes"],
)
def test_a_filtered_selection_by_node_id_is_refused_not_answered_empty(store, call):
    with pytest.raises(ValueError) as refusal:
        call(store)

    message = str(refusal.value)
    assert "'node_id'" in message and "point id" in message
    assert [n.node_id for n in store.get_nodes(["777"])] == ["777"]


def test_a_selection_without_node_ids_still_runs(store):
    found = store.query(VectorStoreQuery(query_embedding=embed("alpha"), similarity_top_k=5, filters=ANY_GROUP))

    assert sorted(n.node_id for n in found.nodes) == ["777", "a"]


def test_node_ids_select_as_before_when_every_point_carries_its_id(make_store):
    built = make_store()
    built.add([text_node("a", "alpha"), text_node("b", "beta")])

    found = built.query(VectorStoreQuery(query_embedding=embed("alpha"), similarity_top_k=5, node_ids=["b"]))

    assert [n.node_id for n in found.nodes] == ["b"]
