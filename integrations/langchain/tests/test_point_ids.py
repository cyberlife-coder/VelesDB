"""The LangChain store keeps a document under ``velesdb_common.ids.point_id``."""

from __future__ import annotations

import pytest

from velesdb_common.ids import point_id, stable_hash_id

U64_MAX = 2**64 - 1


def _stored_ids(store):
    return {row["id"] for row in store._collection.query("SELECT * FROM docs LIMIT 100")}


def test_a_canonical_decimal_id_is_the_point_it_names(make_store):
    store = make_store()
    store.add_texts(["a", "b", "c"], ids=["42", "0", str(U64_MAX)])

    assert _stored_ids(store) == {42, 0, U64_MAX}


@pytest.mark.parametrize("external", ["007", " 7 ", "+7", "٧", "1_000", str(U64_MAX + 1)])
def test_a_string_that_only_resembles_an_integer_is_hashed(make_store, external):
    """``int()`` read each of these as an integer — or, past u64::MAX,
    handed the binding a number it refuses with an OverflowError."""
    store = make_store()
    store.add_texts(["a", "seven"], ids=[external, "7"])

    assert _stored_ids(store) == {stable_hash_id(external), 7}


def test_two_spellings_are_two_documents(make_store):
    store = make_store()
    store.add_texts(["plain", "padded"], ids=["7", "007"])

    assert len(_stored_ids(store)) == 2
    store.delete(["007"])
    assert _stored_ids(store) == {7}


def test_read_and_delete_use_the_rule_the_write_used(make_store):
    store = make_store()
    ids = ["42", "007", "doc-a"]
    store.add_texts(["a", "b", "c"], ids=ids)

    assert sorted(doc.page_content for doc in store.get_by_ids(ids)) == ["a", "b", "c"]
    store.delete(["007", "doc-a"])
    assert _stored_ids(store) == {point_id("42")}
