"""``delete_nodes`` and ``clear`` do what the LlamaIndex protocol declares.

Before: the store inherited both from ``BasePydanticVectorStore``, where they
raise ``NotImplementedError`` — so ``VectorStoreIndex.delete_nodes`` and
``VectorMemory.reset`` failed on a VelesDB store.
"""

from __future__ import annotations

import pytest
import velesdb
from llama_index.core import VectorStoreIndex
from llama_index.core.embeddings.mock_embed_model import MockEmbedding
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)

from conftest import DIMENSION, embed, text_node

GROUPS = {"n1": "x", "n2": "y", "n3": "x", "n4": "y"}
GROUP_X = MetadataFilters(
    filters=[MetadataFilter(key="group", operator=FilterOperator.EQ, value="x")]
)


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node(key, group=group) for key, group in GROUPS.items()])
    return built


def _stored(store):
    nodes, _ = store.scroll()
    return sorted(node.node_id for node in nodes)


def _found(store):
    query = VectorStoreQuery(query_embedding=embed("n1"), similarity_top_k=10)
    return sorted(store.query(query).ids)


# ---------------------------------------------------------------------------
# delete_nodes
# ---------------------------------------------------------------------------


def test_delete_nodes_by_id(store):
    store.delete_nodes(["n1", "n4"])

    assert _stored(store) == _found(store) == ["n2", "n3"]


def test_delete_nodes_by_filter(store):
    store.delete_nodes(filters=GROUP_X)

    assert _stored(store) == _found(store) == ["n2", "n4"]


def test_ids_and_filters_restrict_the_deletion_together(store):
    store.delete_nodes(["n1", "n2"], filters=GROUP_X)

    assert _stored(store) == ["n2", "n3", "n4"]


def test_an_id_that_is_not_stored_is_not_an_error(store):
    store.delete_nodes(["n1", "never-written"])

    assert _stored(store) == ["n2", "n3", "n4"]


@pytest.mark.parametrize("filters", [None, GROUP_X])
def test_an_empty_id_list_designates_nothing(store, filters):
    store.delete_nodes([], filters=filters)

    assert _stored(store) == sorted(GROUPS)


@pytest.mark.parametrize(
    "selection",
    [{}, {"filters": MetadataFilters(filters=[])}],
    ids=["nothing given", "filters that restrict nothing"],
)
def test_a_deletion_that_designates_every_node_is_refused(store, selection):
    with pytest.raises(ValueError, match=r"clear\(\)"):
        store.delete_nodes(**selection)

    assert _stored(store) == sorted(GROUPS)


def test_delete_nodes_refuses_a_keyword_it_does_not_read(store):
    with pytest.raises(TypeError, match="delete_nodes.*'ref_doc_id'"):
        store.delete_nodes(["n1"], ref_doc_id="doc")

    assert _stored(store) == sorted(GROUPS)


def test_delete_nodes_on_a_store_with_no_collection_creates_nothing(make_store):
    store = make_store()

    store.delete_nodes(["n1"])
    store.delete_nodes(filters=GROUP_X)

    assert store.client.list_collections() == []


def test_get_nodes_reads_an_empty_id_list_the_same_way(store):
    assert store.get_nodes([], filters=GROUP_X) == []


def test_the_index_deletes_nodes_through_the_store(store):
    index = VectorStoreIndex.from_vector_store(
        store, embed_model=MockEmbedding(embed_dim=DIMENSION)
    )

    index.delete_nodes(["n2"])

    assert _stored(store) == ["n1", "n3", "n4"]


# ---------------------------------------------------------------------------
# clear
# ---------------------------------------------------------------------------


def test_clear_removes_every_node(store):
    store.clear()

    assert _stored(store) == _found(store) == []
    assert store.is_empty()


def test_a_cleared_store_takes_new_nodes(store):
    store.clear()
    store.add([text_node("n9", group="z")])

    assert _stored(store) == _found(store) == ["n9"]


def test_clear_keeps_the_collection_and_its_configuration(make_store):
    store = make_store(metric="euclidean")
    store.add([text_node("n1")])
    before = store.get_collection_info()

    store.clear()

    after = store.get_collection_info()
    assert store.client.list_collections() != []
    assert (after["dimension"], after["metric"]) == (before["dimension"], before["metric"])


def test_clear_on_a_store_with_no_collection_creates_nothing(make_store):
    store = make_store()

    store.clear()

    assert store.client.list_collections() == []


def _capped(make_store, ceiling):
    """A store over a database whose ``search.max_results`` is *ceiling*."""
    store = make_store()
    config = velesdb.VelesConfigOptions(
        search=velesdb.SearchConfigOptions(max_results=ceiling)
    )
    store._db = velesdb.Database(store.path, config=config)
    return store


def test_clear_empties_a_collection_larger_than_the_result_ceiling(make_store):
    store = _capped(make_store, 3)
    store.add([text_node(f"n{i}") for i in range(10)])

    store.clear()

    assert store.get_collection_info()["point_count"] == 0


def test_delete_nodes_by_filter_reads_past_the_result_ceiling(make_store):
    store = _capped(make_store, 3)
    store.add([text_node(f"n{i}", group="xy"[i % 2]) for i in range(20)])

    store.delete_nodes(filters=GROUP_X)

    assert store.get_collection_info()["point_count"] == 10
