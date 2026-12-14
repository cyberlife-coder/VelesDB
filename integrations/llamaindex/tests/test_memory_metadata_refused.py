"""A fact's or a procedure's metadata is refused, not dropped.

``velesdb``'s semantic memory keeps a fact's id, text and embedding, and its
procedural memory a procedure's id, name, steps, embedding and confidence:
neither has room for metadata. ``add_fact(metadata=...)`` and
``learn(metadata=...)`` accepted a dict and dropped it, documented as
"unused", so a caller who stored it never saw it again. A metadata that
would be dropped is now refused before anything is stored, as
``record_event`` refuses one that is not a dict.
"""

from __future__ import annotations

import pytest

from llamaindex_velesdb import VelesDBProceduralMemory, VelesDBSemanticMemory

VECTOR = [1.0, 0.0, 0.0, 0.0]


@pytest.mark.parametrize("metadata", [{"source": "wiki"}, "wiki", ["wiki"]])
def test_a_fact_with_metadata_is_refused_and_not_stored(tmp_path, metadata):
    memory = VelesDBSemanticMemory(db_path=str(tmp_path), dimension=4)

    with pytest.raises(ValueError, match="metadata") as refusal:
        memory.add_fact(1, "Paris is in France", VECTOR, metadata=metadata)

    assert "add_fact" in str(refusal.value)
    assert memory.query(VECTOR, top_k=5) == []


@pytest.mark.parametrize("metadata", [None, {}])
def test_a_fact_without_metadata_is_stored(tmp_path, metadata):
    memory = VelesDBSemanticMemory(db_path=str(tmp_path), dimension=4)

    memory.add_fact(1, "Paris is in France", VECTOR, metadata=metadata)

    assert [fact["content"] for fact in memory.query(VECTOR, top_k=5)] == [
        "Paris is in France"
    ]


@pytest.mark.parametrize("metadata", [{"owner": "ops"}, "ops"])
def test_a_procedure_with_metadata_is_refused_and_not_learned(tmp_path, metadata):
    memory = VelesDBProceduralMemory(db_path=str(tmp_path), dimension=4)

    with pytest.raises(ValueError, match="metadata") as refusal:
        memory.learn("deploy", ["build", "ship"], metadata, embedding=VECTOR)

    assert "learn" in str(refusal.value)
    assert memory.recall(VECTOR, top_k=5) == []
    with pytest.raises(KeyError):
        memory.reinforce("deploy")


@pytest.mark.parametrize("metadata", [None, {}])
def test_a_procedure_without_metadata_is_learned(tmp_path, metadata):
    memory = VelesDBProceduralMemory(db_path=str(tmp_path), dimension=4)

    memory.learn("deploy", ["build", "ship"], metadata, embedding=VECTOR)

    assert [found["name"] for found in memory.recall(VECTOR, top_k=5)] == ["deploy"]
