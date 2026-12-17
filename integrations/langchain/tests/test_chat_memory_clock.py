"""The chat memory's clock, against the real engine.

A turn is stamped in Unix seconds — the unit ``AgentMemory.auto_expire``
reads when it consolidates old episodes — one second per message at least,
and the clock starts at the newest stamp the store holds.
"""

from __future__ import annotations

import gc
import time
import warnings

import pytest
from velesdb_common.testing import require_extra

velesdb = pytest.importorskip("velesdb")
require_extra("langchain", "dev")

from langchain_velesdb import VelesDBChatMemory  # noqa: E402


def _turn(memory, n: int) -> None:
    memory.save_context({"input": f"question {n}"}, {"output": f"answer {n}"})


def _lines(memory) -> list:
    return memory.load_memory_variables({})["history"].split("\n")


def _expected(*turns: int) -> list:
    return [line for n in turns for line in (f"Human: question {n}", f"AI: answer {n}")]


def _stamps(memory) -> list:
    return sorted(e["timestamp"] for e in memory._memory.episodic.recent(limit=50))


def test_a_turn_is_stamped_in_unix_seconds(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    before = int(time.time())

    _turn(memory, 1)

    human, ai = _stamps(memory)
    assert before <= human <= int(time.time()) + 1
    assert ai == human + 1


def test_a_turn_in_seconds_is_within_reach_of_consolidation(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)

    _turn(memory, 1)

    cutoff = int(time.time()) + 10
    assert len(memory._memory.episodic.older_than(cutoff)) == 2


def test_a_burst_gets_one_second_per_message(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)

    for n in range(3):
        _turn(memory, n)

    stamps = _stamps(memory)
    assert [s - stamps[0] for s in stamps] == [0, 1, 2, 3, 4, 5]
    assert _lines(memory) == _expected(0, 1, 2)


def test_a_reopened_memory_continues_after_a_burst(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    for n in range(3):
        _turn(memory, n)
    del memory
    gc.collect()  # release the database lock before reopening

    reopened = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    _turn(reopened, 3)

    assert _lines(reopened) == _expected(0, 1, 2, 3)


def test_a_cleared_memory_starts_again_on_the_stored_clock(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    for n in range(3):
        _turn(memory, n)

    memory.clear()  # deletes this instance's turns
    _turn(memory, 3)

    assert _lines(memory) == _expected(3)
    assert _stamps(memory)[0] >= int(time.time()) - 1


def test_a_cleared_memory_stamps_after_what_another_writer_left(tmp_path):
    """``clear`` restarts the clock at the newest event still stored.

    Restarting it at zero would stamp the next turn with the wall clock,
    before an event another writer stamped ahead of it.
    """
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    _turn(memory, 0)
    ahead = int(time.time()) + 100
    memory._memory.episodic.record(10**12, '{"role": "human", "content": "other"}', ahead)

    memory.clear()  # deletes this instance's turns, not the other writer's
    _turn(memory, 1)

    assert _stamps(memory) == [ahead, ahead + 1, ahead + 2]


def _millisecond_store(path: str) -> int:
    """A store whose two turns were stamped in milliseconds; its newest stamp."""
    db = velesdb.Database(path)
    episodic = db.agent_memory(dimension=4).episodic
    newest = int(time.time() * 1000)
    episodic.record(1, '{"role": "human", "content": "question 0"}', newest - 1)
    episodic.record(2, '{"role": "ai", "content": "answer 0"}', newest)
    del episodic, db
    gc.collect()
    return newest


def test_a_store_stamped_in_milliseconds_keeps_its_order(tmp_path):
    newest = _millisecond_store(str(tmp_path))

    with pytest.warns(UserWarning, match="milliseconds") as caught:
        memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
        _turn(memory, 1)
        _turn(memory, 2)

    assert len(caught) == 1
    assert _lines(memory) == _expected(0, 1, 2)
    assert _stamps(memory)[-4:] == [newest + 1, newest + 2, newest + 3, newest + 4]


def test_a_store_stamped_in_milliseconds_stays_out_of_reach_of_consolidation(tmp_path):
    _millisecond_store(str(tmp_path))
    with pytest.warns(UserWarning, match="milliseconds"):
        memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)

    assert memory._memory.episodic.older_than(int(time.time()) + 10) == []


def test_a_store_in_seconds_opens_without_a_warning(tmp_path):
    memory = VelesDBChatMemory(path=str(tmp_path), dimension=4)
    _turn(memory, 0)
    del memory
    gc.collect()

    with warnings.catch_warnings():
        warnings.simplefilter("error")
        VelesDBChatMemory(path=str(tmp_path), dimension=4)
