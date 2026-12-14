"""One agent memory per database handle, and one event clock with it.

Before: every memory called ``Database.agent_memory()`` on the shared
handle, and the engine gives each call its own view of the episodic store:
an event one memory recorded was not in another's ``recent()`` until the
database was reopened, so two chat memories on one path saw disjoint
conversations, and each memory's clock started from the newest event it
could see — their stamps interleaved (review r2 M2). The registry now owns
one agent memory per database handle, and the clock that stamps its
events; every adapter takes both from here.
"""

from __future__ import annotations

import gc
import weakref

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common.database import open_agent_memory  # noqa: E402


def test_the_same_path_shares_one_memory(tmp_path):
    first = open_agent_memory(str(tmp_path / "db"), dimension=4)
    second = open_agent_memory(str(tmp_path / "db"), dimension=4)

    assert second is first


def test_what_one_user_records_the_other_reads(tmp_path):
    first = open_agent_memory(str(tmp_path / "db"), dimension=4)
    second = open_agent_memory(str(tmp_path / "db"), dimension=4)

    first.memory.episodic.record(event_id=1, description="from first", timestamp=100)

    assert [event["id"] for event in second.memory.episodic.recent(limit=5)] == [1]


def test_another_dimension_for_an_open_memory_is_refused(tmp_path):
    held = open_agent_memory(str(tmp_path / "db"), dimension=4)

    with pytest.raises(ValueError, match="dimension 4.*dimension 8"):
        open_agent_memory(str(tmp_path / "db"), dimension=8)
    assert held.dimension == 4


@pytest.mark.parametrize("dimension", [True, 2.0, "4", 0, -1])
def test_a_dimension_that_is_not_a_positive_integer_is_refused_by_name(tmp_path, dimension):
    # Before: ``True`` reached ``Database.agent_memory`` as dimension 1, and
    # every adapter memory (LangChain and LlamaIndex) opens through here.
    with pytest.raises(ValueError, match="dimension"):
        open_agent_memory(str(tmp_path / "db"), dimension=dimension)


def test_the_clock_is_shared_so_stamps_never_tie(tmp_path):
    first = open_agent_memory(str(tmp_path / "db"), dimension=4)
    second = open_agent_memory(str(tmp_path / "db"), dimension=4)
    first.open_clock()
    second.open_clock()

    stamps = [user.next_timestamp() for user in (first, second, first, second)]

    assert stamps == sorted(set(stamps))


def test_opening_the_clock_again_never_moves_it_back(tmp_path, monkeypatch):
    """A new user opens the clock on a memory that already stamped events
    the store does not hold yet (they are stamped before they are written).
    No test pinned that ``open_clock`` keeps the later of the two (review r3
    L6): reset to the store's newest stamp, the next event tied an earlier
    one. The wall clock is frozen so the stamps run ahead of it."""
    import velesdb_common.memory as memory_module

    monkeypatch.setattr(memory_module.time, "time", lambda: 1_000_000)
    shared = open_agent_memory(str(tmp_path / "db"), dimension=4)
    shared.open_clock()
    stamped = [shared.next_timestamp() for _ in range(3)]

    shared.open_clock()

    assert stamped == [1_000_000, 1_000_001, 1_000_002]
    assert shared.next_timestamp() == 1_000_003


def test_opening_the_clock_starts_after_the_newest_stored_event(tmp_path):
    shared = open_agent_memory(str(tmp_path / "db"), dimension=4)
    future = 4_000_000_000
    shared.memory.episodic.record(event_id=1, description="ahead", timestamp=future)

    shared.open_clock()

    assert shared.next_timestamp() == future + 1


def test_the_memory_and_the_database_are_released_with_their_last_user(tmp_path):
    path = str(tmp_path / "db")
    shared = open_agent_memory(path, dimension=4)
    gone = weakref.ref(shared)

    del shared
    gc.collect()

    assert gone() is None
    assert isinstance(velesdb.Database(path), velesdb.Database), "the engine's lock is free"
