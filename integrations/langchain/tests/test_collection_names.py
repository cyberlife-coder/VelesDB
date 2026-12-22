"""A collection name the engine admits works in the statements the store writes.

Before: ``contains_text_search`` wrote the collection's and the column's
names bare into a VelesQL statement. The engine admits hyphens and leading
digits in a collection name, and VelesQL words as names; the grammar does
not admit them as bare identifiers, so the search raised a parse error.
"""

from __future__ import annotations

import pytest

NAMES = ["my-docs", "9lives", "select", "order"]


@pytest.mark.parametrize("name", NAMES)
def test_contains_text_search_works_whatever_the_collection_is_called(make_store, name):
    store = make_store(name)
    store.add_texts(["alpha beta", "gamma delta"], ids=["1", "2"])

    found = store.contains_text_search(name, "text", "gamma")

    assert [doc.page_content for doc in found] == ["gamma delta"]


def test_contains_text_search_reads_a_column_named_like_a_velesql_word(make_store):
    store = make_store("my-docs")
    store.add_texts(["first", "second"], metadatas=[{"order": "alpha beta"}, {"order": "gamma"}])

    found = store.contains_text_search("my-docs", "order", "beta")

    assert [doc.page_content for doc in found] == ["first"]
