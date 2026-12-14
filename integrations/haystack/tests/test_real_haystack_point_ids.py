"""The Haystack store keeps a document under ``velesdb_common.ids.point_id``."""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from velesdb_common.ids import point_id, stable_hash_id  # noqa: E402

from .conftest import embed  # noqa: E402

U64_MAX = 2**64 - 1


def _doc(doc_id: str) -> Document:
    return Document(id=doc_id, content=doc_id, embedding=embed(doc_id))


def _stored_ids(store):
    return {row["id"] for row in store._get_collection().query("SELECT * FROM docs LIMIT 100")}


def test_a_canonical_decimal_document_id_is_the_point_it_names(make_store):
    """Every document id was hashed, ``"42"`` included: the document a
    LangChain store or a REST client wrote as point 42 was another point."""
    store = make_store()
    store.write_documents([_doc("42"), _doc("0"), _doc(str(U64_MAX))])

    assert _stored_ids(store) == {42, 0, U64_MAX}


@pytest.mark.parametrize("external", ["007", " 7 ", "+7", "٧", str(U64_MAX + 1), "doc-a"])
def test_any_other_document_id_is_hashed(make_store, external):
    store = make_store()
    store.write_documents([_doc(external), _doc("7")])

    assert _stored_ids(store) == {stable_hash_id(external), 7}


def test_delete_uses_the_rule_the_write_used(make_store):
    store = make_store()
    store.write_documents([_doc("42"), _doc("007"), _doc("doc-a")])

    store.delete_documents(["42", "doc-a"])

    assert _stored_ids(store) == {point_id("007")}
    assert [d.id for d in store.filter_documents()] == ["007"]
