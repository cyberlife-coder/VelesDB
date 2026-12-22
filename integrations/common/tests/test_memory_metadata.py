"""A metadata the engine's memory has no room for is refused, not dropped."""

from types import MappingProxyType

import pytest

from velesdb_common.memory import refuse_unkept_metadata


@pytest.mark.parametrize("metadata", [None, {}, MappingProxyType({})])
def test_no_metadata_passes(metadata):
    refuse_unkept_metadata("Memory.add", "a fact's text", metadata)


@pytest.mark.parametrize("metadata", [{"a": 1}, "a", ["a"], 0, False])
def test_a_metadata_that_would_be_dropped_is_refused_naming_the_method(metadata):
    with pytest.raises(ValueError) as refusal:
        refuse_unkept_metadata("Memory.add", "a fact's text", metadata)

    assert "Memory.add(metadata=...)" in str(refusal.value)
    assert "a fact's text" in str(refusal.value)


@pytest.mark.parametrize("metadata", ["a", ["a"], [], 0, False])
def test_a_value_that_is_no_mapping_is_refused_as_what_it_is(metadata):
    # Before: ``metadata=[]`` or ``0`` was refused as a metadata "that would
    # be dropped", which it is not: it is no metadata at all (review r3).
    with pytest.raises(ValueError) as refusal:
        refuse_unkept_metadata("Memory.add", "a fact's text", metadata)

    message = str(refusal.value)
    assert "Memory.add(metadata=...) takes None or a dict" in message
    assert f"got {type(metadata).__name__}" in message
    assert "would be dropped" not in message


def test_a_mapping_with_entries_is_refused_as_dropped():
    with pytest.raises(ValueError, match="would be dropped"):
        refuse_unkept_metadata("Memory.add", "a fact's text", MappingProxyType({"a": 1}))
