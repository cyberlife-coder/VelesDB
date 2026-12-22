"""``VelesDBEpisodicMemory`` stamps on the same clock as the chat memory.

Both write the database's one episodic store. An event stamped with the
bare wall clock would land in the middle of a chat burst recorded just
before it, and two events of one second would share a stamp.
"""

from __future__ import annotations

import gc
import time

from llamaindex_velesdb import VelesDBChatMemory, VelesDBEpisodicMemory

VECTOR = [0.1, 0.2, 0.3, 0.4]


def _stamps(memory) -> list:
    return sorted(e["timestamp"] for e in memory._memory.episodic.recent(limit=50))


def test_an_event_is_stamped_in_unix_seconds(tmp_path):
    memory = VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)
    before = int(time.time())

    memory.record_event("step", {"n": 0}, VECTOR)

    assert before <= _stamps(memory)[0] <= int(time.time()) + 1


def test_a_burst_of_events_gets_strictly_increasing_stamps(tmp_path):
    memory = VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)

    for n in range(5):
        memory.record_event("step", {"n": n}, VECTOR)

    stamps = _stamps(memory)
    assert [s - stamps[0] for s in stamps] == [0, 1, 2, 3, 4]


def test_an_event_recorded_after_a_chat_burst_comes_after_it(tmp_path):
    chat = VelesDBChatMemory(db_path=str(tmp_path), dimension=4)
    for n in range(3):
        chat.save_context({"input": f"q{n}"}, {"output": f"a{n}"})
    newest_turn = _stamps(chat)[-1]
    del chat
    gc.collect()  # release the database lock before reopening

    memory = VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)
    event_id = memory.record_event("step", {"n": 0}, VECTOR)

    newest = memory.recent(limit=1)[0]
    assert newest["id"] == event_id
    assert newest["timestamp"] == newest_turn + 1


def test_a_cleared_memory_continues_after_its_burst(tmp_path):
    memory = VelesDBEpisodicMemory(db_path=str(tmp_path), dimension=4)
    for n in range(4):
        memory.record_event("step", {"n": n}, VECTOR)
    newest = _stamps(memory)[-1]

    memory.clear()
    memory.record_event("step", {"n": 4}, VECTOR)

    assert _stamps(memory)[-1] == newest + 1
