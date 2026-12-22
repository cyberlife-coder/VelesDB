"""Two memories on one database read and stamp one store.

Before: each memory had its own view of the database's episodic store (the
engine gives every ``Database.agent_memory()`` call one), so a chat memory
did not see the turns another memory on its path recorded until the
database was reopened, and each stamped from its own clock (review r2 M2).
"""

from __future__ import annotations

from llamaindex_velesdb import (
    VelesDBChatMemory,
    VelesDBEpisodicMemory,
    VelesDBSemanticMemory,
)


def _history(memory):
    return memory.load_memory_variables({})["history"]


def test_two_chat_memories_on_one_path_see_one_conversation(tmp_path):
    first = VelesDBChatMemory(db_path=str(tmp_path), dimension=4)
    second = VelesDBChatMemory(db_path=str(tmp_path), dimension=4)

    first.save_context({"input": "A1"}, {"output": "a1"})
    second.save_context({"input": "B1"}, {"output": "b1"})
    first.save_context({"input": "A2"}, {"output": "a2"})

    expected = "Human: A1\nAI: a1\nHuman: B1\nAI: b1\nHuman: A2\nAI: a2"
    assert _history(first) == expected
    assert _history(second) == expected


def test_a_chat_and_an_episodic_memory_stamp_from_one_clock(tmp_path):
    chat = VelesDBChatMemory(db_path=str(tmp_path), dimension=4)
    events = VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)

    for _ in range(3):
        chat.save_context({"input": "q"}, {"output": "a"})
        events.record_event("tick", {}, [1.0, 0.0, 0.0, 0.0])

    stamps = [event["timestamp"] for event in chat._memory.episodic.recent(limit=20)]
    assert len(stamps) == 9 and len(set(stamps)) == 9


def test_every_memory_on_a_path_holds_one_agent_memory(tmp_path):
    memories = [
        VelesDBChatMemory(db_path=str(tmp_path), dimension=4),
        VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4),
        VelesDBSemanticMemory(db_path=str(tmp_path), dimension=4),
    ]

    assert len({id(memory._memory) for memory in memories}) == 1
