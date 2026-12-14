"""Document meta cannot shadow the fields the store writes itself.

Before: a ``meta`` key named ``content`` or ``_doc_id`` was dropped from the
payload without a word — the document came back with less meta than it was
written with. The LangChain and LlamaIndex stores refuse; so does this one.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402


def _doc(**meta):
    return Document(id="d1", content="the content", embedding=embed("the content"), meta=meta)


@pytest.mark.parametrize("key", ["content", "_doc_id"])
@pytest.mark.parametrize("write", ["write_documents", "stream_insert", "write_documents_streaming"])
def test_a_meta_key_named_like_a_payload_field_is_refused(make_store, write, key):
    store = make_store()

    with pytest.raises(ValueError, match=f"Metadata key '{key}' is a payload field"):
        getattr(store, write)([_doc(**{key: "a meta value", "lang": "en"})])

    assert store._get_db().list_collections() == []


def test_meta_is_stored_and_returned_whole(make_store):
    meta = {"lang": "en", "tags": ["a", "b"], "nested": {"k": [1, None]}, "missing": None}
    store = make_store()
    store.write_documents([_doc(**meta)])

    (document,) = store.filter_documents()

    assert (document.id, document.content, document.meta) == ("d1", "the content", meta)
