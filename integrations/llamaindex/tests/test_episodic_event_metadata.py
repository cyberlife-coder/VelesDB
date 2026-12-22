"""``record_event(metadata=...)`` is stored with the event.

It was accepted and dropped (its docstring said "Unused"): the event read
back carried its type and data, and nothing of the metadata.
"""

from __future__ import annotations

import json

import pytest

from llamaindex_velesdb import VelesDBEpisodicMemory

VECTOR = [0.1, 0.2, 0.3, 0.4]


@pytest.fixture
def memory(tmp_path):
    return VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)


def _events(memory):
    return [json.loads(e["description"]) for e in memory.recent(limit=10)]


def test_the_metadata_is_read_back_with_the_event(memory):
    memory.record_event("step", {"n": 1}, VECTOR, metadata={"source": "tool", "tags": ["a"]})

    assert _events(memory) == [
        {"type": "step", "data": {"n": 1}, "metadata": {"source": "tool", "tags": ["a"]}}
    ]


def test_recall_returns_it_too(memory):
    memory.record_event("step", {"n": 1}, VECTOR, metadata={"source": "tool"})

    (hit,) = memory.recall(VECTOR, top_k=1)

    assert json.loads(hit["description"])["metadata"] == {"source": "tool"}


def test_an_event_without_metadata_is_stored_as_before(memory):
    memory.record_event("step", {"n": 1}, VECTOR)

    assert _events(memory) == [{"type": "step", "data": {"n": 1}}]


@pytest.mark.parametrize("bad", ["tool", ["a"], 3])
def test_metadata_that_is_not_a_dict_is_refused(memory, bad):
    with pytest.raises(ValueError, match="metadata"):
        memory.record_event("step", {"n": 1}, VECTOR, metadata=bad)

    assert _events(memory) == []
