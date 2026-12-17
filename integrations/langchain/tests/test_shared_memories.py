"""Two memories on one database read and stamp one store.

Before: each memory had its own view of the database's episodic store (the
engine gives every ``Database.agent_memory()`` call one), so two
``VelesDBChatMemory`` on one path saw disjoint conversations until the
database was reopened, and each stamped from its own clock (review r2 M2).
"""

import tempfile

import pytest
from velesdb_common.testing import require_extra

pytest.importorskip("velesdb")
require_extra("langchain.memory.chat_memory", "dev")


@pytest.fixture
def path():
    with tempfile.TemporaryDirectory(prefix="velesdb_shared_memories_") as tmpdir:
        yield tmpdir


def _history(memory):
    return memory.load_memory_variables({})["history"]


def test_two_chat_memories_on_one_path_see_one_conversation(path):
    from langchain_velesdb import VelesDBChatMemory

    first = VelesDBChatMemory(path=path, dimension=4)
    second = VelesDBChatMemory(path=path, dimension=4)

    first.save_context({"input": "A1"}, {"output": "a1"})
    second.save_context({"input": "B1"}, {"output": "b1"})
    first.save_context({"input": "A2"}, {"output": "a2"})

    expected = "Human: A1\nAI: a1\nHuman: B1\nAI: b1\nHuman: A2\nAI: a2"
    assert _history(first) == expected
    assert _history(second) == expected
    assert _history(VelesDBChatMemory(path=path, dimension=4)) == expected


def test_their_stamps_never_tie(path):
    from langchain_velesdb import VelesDBChatMemory

    first = VelesDBChatMemory(path=path, dimension=4)
    second = VelesDBChatMemory(path=path, dimension=4)
    for memory in (first, second, first, second):
        memory.save_context({"input": "q"}, {"output": "a"})

    stamps = [event["timestamp"] for event in first._memory.episodic.recent(limit=20)]
    assert len(stamps) == 8 and len(set(stamps)) == 8


def test_a_semantic_and_a_chat_memory_share_the_database(path):
    from langchain_velesdb import VelesDBChatMemory, VelesDBSemanticMemory

    chat = VelesDBChatMemory(path=path, dimension=4)
    facts = VelesDBSemanticMemory(path=path, dimension=4, embedding=_Embed())

    facts.add_fact("sky is blue")
    chat.save_context({"input": "q"}, {"output": "a"})

    assert facts._memory is chat._memory
    assert _history(chat) == "Human: q\nAI: a"


class _Embed:
    def embed_query(self, text):
        return [1.0, 0.0, 0.0, 0.0]

    def embed_documents(self, texts):
        return [self.embed_query(text) for text in texts]
