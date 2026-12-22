"""One rule for what goes into a point's payload next to the adapter's own fields."""

from __future__ import annotations

import pytest

from velesdb_common.payload import merge_metadata

WHOLE = {
    "lang": "en",
    "year": 2024,
    "ratio": 0.5,
    "draft": False,
    "tags": ["a", "b"],
    "nested": {"k": [1, {"z": None}]},
    "missing": None,
}


def test_the_metadata_is_stored_whole_next_to_the_fields():
    payload = merge_metadata({"text": "hello", "node_id": "n1"}, WHOLE)

    assert payload == {"text": "hello", "node_id": "n1", **WHOLE}


@pytest.mark.parametrize("metadata", [None, {}])
def test_no_metadata_leaves_the_fields(metadata):
    assert merge_metadata({"text": "hello"}, metadata) == {"text": "hello"}


def test_neither_argument_is_modified():
    fields, metadata = {"text": "hello"}, {"lang": "en"}

    merge_metadata(fields, metadata)

    assert (fields, metadata) == ({"text": "hello"}, {"lang": "en"})


@pytest.mark.parametrize("key", ["text", "node_id"])
def test_a_metadata_key_that_is_a_field_is_refused(key):
    with pytest.raises(ValueError) as refusal:
        merge_metadata({"text": "hello", "node_id": "n1"}, {key: "other", "lang": "en"})

    message = str(refusal.value)
    assert message.startswith(f"Metadata key '{key}' is a payload field this store writes itself")
    assert "'node_id', 'text'" in message
    assert "rename" in message


def test_a_field_the_adapter_owns_is_reserved_even_when_this_point_lacks_it():
    with pytest.raises(ValueError, match="'ref_doc_id'"):
        merge_metadata({"text": "hello"}, {"ref_doc_id": "d1"}, reserved=("ref_doc_id",))


def test_every_reserved_key_met_is_named():
    with pytest.raises(ValueError, match=r"Metadata keys 'content', '_doc_id' are payload fields"):
        merge_metadata({"content": "c", "_doc_id": "d"}, {"content": 1, "_doc_id": 2})


@pytest.mark.parametrize("key", [1, None, ("a", "b")])
def test_a_metadata_key_is_a_string(key):
    with pytest.raises(TypeError, match="Metadata keys must be strings"):
        merge_metadata({"text": "hello"}, {key: "v"})
