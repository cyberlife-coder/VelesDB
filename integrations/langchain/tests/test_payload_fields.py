"""Metadata cannot overwrite the fields the store writes itself.

Before: the payload was ``{"text": text}`` updated with the metadata, so
``metadatas=[{"text": ...}]`` replaced the document's text with a metadata
value, silently — and the metadata key was gone on the way back.
"""

from __future__ import annotations

import pytest

WRITES = {
    "add_texts": lambda s, m: s.add_texts(["the text"], metadatas=[m]),
    "add_texts_bulk": lambda s, m: s.add_texts_bulk(["the text"], metadatas=[m]),
    "stream_insert": lambda s, m: s.stream_insert(["the text"], metadatas=[m]),
    "add_texts_streaming": lambda s, m: s.add_texts_streaming(["the text"], metadatas=[m]),
}


@pytest.mark.parametrize("name", sorted(WRITES))
def test_a_metadata_key_named_like_a_payload_field_is_refused(make_store, name):
    # Refused with the other argument checks, before the texts are embedded
    # and before a streaming write's own refusal (review r3 L1).
    store = make_store()
    embedded = []
    embed = store._embedding.embed_documents
    store._embedding.embed_documents = lambda texts: embedded.append(texts) or embed(texts)

    with pytest.raises(ValueError, match="Metadata key 'text' is a payload field"):
        WRITES[name](store, {"text": "a metadata value", "lang": "en"})

    assert store._get_db().list_collections() == []
    assert embedded == []


def test_metadata_is_stored_and_returned_whole(make_store):
    metadata = {"lang": "en", "tags": ["a", "b"], "nested": {"k": [1, None]}, "missing": None}
    store = make_store()
    store.add_texts(["the text"], metadatas=[metadata], ids=["d1"])

    (document,) = store.get_by_ids(["d1"])

    assert document.page_content == "the text"
    assert {k: document.metadata[k] for k in metadata} == metadata
