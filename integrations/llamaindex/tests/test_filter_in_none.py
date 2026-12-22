"""A ``None`` in an ``IN`` list selects nothing, as in LlamaIndex's reference.

``MetadataFilter`` refuses ``None`` inside a list, so the case is reached
through a filter built without validation (``model_construct``) or through
an object of another type. The reference filter
(``build_metadata_filter_fn``) never selects a node for the ``None``: a node
whose key is absent or ``None`` is in no list. No test pinned it: handing
the list to the engine with its ``None`` left the suite green.
"""

from __future__ import annotations

from types import SimpleNamespace

import pytest
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)
from llama_index.core.vector_stores.utils import build_metadata_filter_fn

from conftest import embed, text_node
from llamaindex_velesdb.filter_ops import metadata_filters_to_core_filter

METADATA = {"a": {"s": "xa"}, "b": {"s": "yb"}, "n": {"s": None}, "e": {}}


def _in(values):
    leaf = MetadataFilter.model_construct(key="s", operator=FilterOperator.IN, value=values)
    return MetadataFilters.model_construct(filters=[leaf], condition="and")


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node(key, **metadata) for key, metadata in METADATA.items()])
    return built


def _selected(store, filters):
    query = VectorStoreQuery(
        query_embedding=embed("a"), similarity_top_k=len(METADATA), filters=filters
    )
    return sorted(node.node_id for node in store.query(query).nodes)


def _reference(filters):
    return sorted(
        key for key, metadata in METADATA.items()
        if build_metadata_filter_fn(lambda _, m=metadata: m, filters)("_")
    )


@pytest.mark.parametrize("values", [[None, "xa"], ["xa", None], [None]])
def test_a_none_in_the_list_selects_what_the_reference_selects(store, values):
    assert _selected(store, _in(values)) == _reference(_in(values))


def test_a_none_in_the_list_is_dropped_from_the_engine_filter():
    with_none = SimpleNamespace(
        filters=[SimpleNamespace(key="s", operator="in", value=[None, "xa"])], condition="and"
    )
    without = SimpleNamespace(
        filters=[SimpleNamespace(key="s", operator="in", value=["xa"])], condition="and"
    )

    assert metadata_filters_to_core_filter(with_none) == metadata_filters_to_core_filter(without)
