"""Each place a filter selects other nodes than LlamaIndex's reference, pinned and listed.

``test_filter_semantics.py`` compares generated filters with the reference
(``build_metadata_filter_fn``) on scalar and list metadata. Three
differences sat outside it and outside the README's list: a key with a dot,
an ordering of a list against a list, and ``CONTAINS`` on a dict. The engine
cannot answer them as the reference does (it reads a dotted key as a path,
orders no list, and tests membership of a list only), so each is pinned
here, both sides, and named in the README.
"""

from __future__ import annotations

from pathlib import Path

import pytest
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)
from llama_index.core.vector_stores.utils import build_metadata_filter_fn

from conftest import embed, text_node

METADATA = {
    "flat": {"a.b": 1, "tags": ["p", "q"], "d": {"x": 1}},
    "nested": {"a": {"b": 1}, "tags": ["x"], "d": {"y": 1}},
}
README = Path(__file__).resolve().parents[1] / "README.md"


@pytest.fixture(scope="module")
def store(tmp_path_factory):
    from llamaindex_velesdb import VelesDBVectorStore

    built = VelesDBVectorStore(path=str(tmp_path_factory.mktemp("diffs") / "db"), collection_name="docs")
    built.add([text_node(key, **metadata) for key, metadata in METADATA.items()])
    return built


def _reference(leaf):
    match = build_metadata_filter_fn(lambda key: METADATA[key], MetadataFilters(filters=[leaf]))
    return sorted(key for key in METADATA if match(key))


def _selected(store, leaf):
    query = VectorStoreQuery(
        query_embedding=embed("flat"), similarity_top_k=len(METADATA), filters=MetadataFilters(filters=[leaf])
    )
    return sorted(store.query(query).ids)


def test_a_dotted_key_is_a_path_into_nested_metadata(store):
    leaf = MetadataFilter(key="a.b", operator=FilterOperator.EQ, value=1)

    assert _reference(leaf) == ["flat"]
    assert _selected(store, leaf) == ["nested"]


def test_an_ordering_of_a_list_against_a_list_selects_nothing(store):
    leaf = MetadataFilter(key="tags", operator=FilterOperator.LT, value=["y"])

    assert _reference(leaf) == ["flat", "nested"]
    assert _selected(store, leaf) == []


def test_contains_on_a_dict_selects_nothing(store):
    leaf = MetadataFilter(key="d", operator=FilterOperator.CONTAINS, value="x")

    assert _reference(leaf) == ["flat"]
    assert _selected(store, leaf) == []


@pytest.mark.parametrize(
    "difference",
    [
        "A key with a dot is a path into nested metadata",
        "An ordering of a list against a list",
        "`CONTAINS` on a dict value",
    ],
)
def test_the_readme_lists_the_difference(difference):
    text = README.read_text(encoding="utf-8")
    listed = text[text.index("What differs from the reference:"):text.index("A plain `{key: value}` dict")]

    assert difference in listed
