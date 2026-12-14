"""A metadata the engine's memory has no room for is refused, not dropped."""

import pytest

from velesdb_common.memory import refuse_unkept_metadata


@pytest.mark.parametrize("metadata", [None, {}])
def test_no_metadata_passes(metadata):
    refuse_unkept_metadata("Memory.add", "a fact's text", metadata)


@pytest.mark.parametrize("metadata", [{"a": 1}, "a", ["a"], 0, False])
def test_a_metadata_that_would_be_dropped_is_refused_naming_the_method(metadata):
    with pytest.raises(ValueError) as refusal:
        refuse_unkept_metadata("Memory.add", "a fact's text", metadata)

    assert "Memory.add(metadata=...)" in str(refusal.value)
    assert "a fact's text" in str(refusal.value)
