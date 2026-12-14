"""The clock every episodic writer of the integrations stamps with.

``AgentMemory.auto_expire`` consolidates the episodic events older than
``now - consolidation_age_threshold`` with ``now`` in Unix seconds, so a
stamp is a Unix second. The clock also never goes back behind what the
store already holds, or a later event would replay before an earlier one.
"""

from __future__ import annotations

import warnings
from typing import Any, Dict, List

import pytest

from velesdb_common import memory as memory_module
from velesdb_common import next_event_timestamp, open_event_clock

NOW = 1_800_000_000


class _Episodic:
    """``recent(limit)`` of an episodic store holding ``stamps``."""

    def __init__(self, *stamps: int) -> None:
        self._stamps = sorted(stamps, reverse=True)

    def recent(self, limit: int = 10) -> List[Dict[str, Any]]:
        return [
            {"id": n, "description": "", "timestamp": stamp}
            for n, stamp in enumerate(self._stamps[:limit])
        ]


@pytest.fixture(autouse=True)
def _wall_clock(monkeypatch):
    monkeypatch.setattr(memory_module.time, "time", lambda: NOW + 0.75)


def test_a_stamp_is_the_wall_clock_in_unix_seconds():
    assert next_event_timestamp(0) == NOW


def test_a_stamp_behind_the_wall_clock_gives_the_wall_clock():
    assert next_event_timestamp(NOW - 3600) == NOW


@pytest.mark.parametrize("last", [NOW, NOW + 4])
def test_a_stamp_never_repeats_or_goes_back(last):
    assert next_event_timestamp(last) == last + 1


def test_an_empty_store_starts_the_clock_at_zero():
    assert open_event_clock(_Episodic()) == 0


def test_a_store_starts_the_clock_at_its_newest_stamp():
    assert open_event_clock(_Episodic(NOW - 50, NOW + 7, NOW - 1)) == NOW + 7


def test_a_store_in_seconds_opens_without_a_warning():
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        open_event_clock(_Episodic(NOW))


def test_a_store_stamped_in_milliseconds_is_reported_when_opened():
    with pytest.warns(UserWarning, match="milliseconds") as caught:
        last = open_event_clock(_Episodic(NOW * 1000))

    assert last == NOW * 1000
    assert len(caught) == 1


def test_the_millisecond_report_starts_at_the_documented_floor():
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        open_event_clock(_Episodic(memory_module.MILLISECOND_STAMPS_FROM - 1))
    with pytest.warns(UserWarning):
        open_event_clock(_Episodic(memory_module.MILLISECOND_STAMPS_FROM))
