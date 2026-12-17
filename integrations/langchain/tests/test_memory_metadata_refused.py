"""A procedure's metadata is refused, not dropped.

``velesdb``'s procedural memory keeps a procedure's id, name, steps,
embedding and confidence, and no metadata. ``learn(metadata=...)`` accepted
a dict and dropped it, documented as "unused". A metadata that would be
dropped is now refused before anything is stored or embedded.
"""

import tempfile

import pytest
from velesdb_common.testing import require_extra

pytest.importorskip("velesdb")
require_extra("langchain.memory.chat_memory", "dev")

VECTOR = [1.0, 0.0, 0.0, 0.0]


class _CountingEmbeddings:
    def __init__(self):
        self.calls = 0

    def embed_query(self, text):
        self.calls += 1
        return list(VECTOR)


@pytest.fixture
def path():
    with tempfile.TemporaryDirectory(prefix="velesdb_memory_metadata_") as tmpdir:
        yield tmpdir


@pytest.mark.parametrize("metadata", [{"owner": "ops"}, "ops"])
def test_a_procedure_with_metadata_is_refused_before_anything_happens(path, metadata):
    from langchain_velesdb import VelesDBProceduralMemory

    embeddings = _CountingEmbeddings()
    memory = VelesDBProceduralMemory(path=path, dimension=4, embeddings=embeddings)

    with pytest.raises(ValueError, match="metadata") as refusal:
        memory.learn("deploy", ["build", "ship"], metadata)

    assert "learn" in str(refusal.value)
    assert embeddings.calls == 0
    assert memory.recall("deploy", top_k=5, embedding=VECTOR) == []


@pytest.mark.parametrize("metadata", [None, {}])
def test_a_procedure_without_metadata_is_learned(path, metadata):
    from langchain_velesdb import VelesDBProceduralMemory

    memory = VelesDBProceduralMemory(path=path, dimension=4)

    memory.learn("deploy", ["build", "ship"], metadata, embedding=VECTOR)

    assert [found["name"] for found in memory.recall("deploy", top_k=5, embedding=VECTOR)] == ["deploy"]
