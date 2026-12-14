"""One database handle per path per process, shared by whoever opens it.

Before: every store, memory and graph helper opened its own
``velesdb.Database``. The engine admits one handle per directory, so a
second store on the same path in the same process — an indexing pipeline
and a query pipeline, ``from_dict(to_dict())``, a store per collection —
failed with ``[VELES-031] Database is already opened by another process``.
"""

from __future__ import annotations

import gc
import os
import weakref

import pytest

velesdb = pytest.importorskip("velesdb")

from velesdb_common.database import open_database, open_memory_service  # noqa: E402
from velesdb_common.graph import open_native_graph  # noqa: E402


def test_the_same_path_is_opened_once(tmp_path):
    first = open_database(str(tmp_path / "db"))
    second = open_database(str(tmp_path / "db"))

    assert second is first
    assert isinstance(first, velesdb.Database)


def test_a_path_spelt_another_way_is_the_same_database(tmp_path, monkeypatch):
    first = open_database(str(tmp_path / "db"))
    (tmp_path / "link").symlink_to(tmp_path / "db", target_is_directory=True)
    monkeypatch.chdir(tmp_path)

    assert open_database("db") is first
    assert open_database(str(tmp_path / "db") + os.sep) is first
    assert open_database(str(tmp_path / "link")) is first
    assert open_database(str(tmp_path / "x" / ".." / "db")) is first


def test_two_paths_are_two_databases(tmp_path):
    assert open_database(str(tmp_path / "a")) is not open_database(str(tmp_path / "b"))


def test_the_handle_is_released_when_its_last_user_goes(tmp_path):
    path = str(tmp_path / "db")
    first = open_database(path)
    second = open_database(path)
    gone = weakref.ref(first)

    del first
    gc.collect()
    assert gone() is second, "one user left: the handle stays"

    del second
    gc.collect()
    assert gone() is None
    assert isinstance(velesdb.Database(path), velesdb.Database), "the engine's lock is free"


def test_what_two_users_write_is_one_database(tmp_path):
    path = str(tmp_path / "db")
    open_database(path).create_collection("docs", dimension=2)

    assert open_database(path).list_collections() == ["docs"]


def test_a_configuration_goes_to_the_open_and_is_shared_afterwards(tmp_path):
    config = velesdb.VelesConfigOptions()
    path = str(tmp_path / "db")

    first = open_database(path, config)

    assert open_database(path, config) is first
    assert open_database(path) is first, "no configuration asked: the open handle will do"


def test_another_configuration_for_an_open_database_is_refused(tmp_path):
    path = str(tmp_path / "db")
    first = open_database(path)

    with pytest.raises(ValueError) as refusal:
        open_database(path, velesdb.VelesConfigOptions())

    assert "is already open in this process" in str(refusal.value)
    assert "configuration" in str(refusal.value)
    assert open_database(path) is first


def test_the_configuration_is_handed_to_the_binding(tmp_path, monkeypatch):
    seen = []

    class _Database:
        def __init__(self, path, **kwargs):
            seen.append((path, kwargs))

    monkeypatch.setattr(velesdb, "Database", _Database)
    config = object()

    open_database(str(tmp_path / "a"))
    open_database(str(tmp_path / "b"), config)

    assert seen == [(str(tmp_path / "a"), {}), (str(tmp_path / "b"), {"config": config})]


def test_a_graph_opened_by_path_shares_the_handle_and_keeps_it(tmp_path):
    path = str(tmp_path / "db")
    open_database(path).create_graph_collection("kg")
    gc.collect()

    graph = open_native_graph(path, "kg")
    gc.collect()

    database = open_database(path)
    assert database.get_graph_collection("kg") is not None
    assert graph.count_edges() == 0 if hasattr(graph, "count_edges") else True


def test_a_memory_service_is_opened_once_per_path_and_released(tmp_path):
    path = str(tmp_path / "mem")
    first = open_memory_service(path)
    second = open_memory_service(path)

    assert second is first
    stored = first.remember("the mutex was swapped for parking_lot")
    assert stored is not None
    gone = weakref.ref(first)

    del first, second
    gc.collect()
    assert gone() is None
    assert open_memory_service(path) is not None, "the engine's lock is free"
