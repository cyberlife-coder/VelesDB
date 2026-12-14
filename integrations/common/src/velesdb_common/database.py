"""One ``velesdb`` handle per database directory per process.

The engine admits one open handle per directory (``[VELES-031]``,
"already opened by another process", is what a second one gets — in the
same process too). A store, a memory and a graph helper each used to open
their own, so two of them on one path could not coexist: an indexing
pipeline and a query pipeline, ``from_dict(to_dict())``, one store per
collection. Every adapter opens through here instead, and whoever asks for
a path that is open gets the handle that is.

The registry holds the handles weakly: a handle is released, and the
engine's lock with it, when its last user goes. Across processes the
engine's lock remains — one process per database directory.

The engine also gives every ``Database.agent_memory()`` call its own view of
the episodic store: what one view records, another does not read until the
database is reopened. So the registry owns one agent memory per database
handle too (:func:`open_agent_memory`), with the clock that stamps its
events, and every memory adapter takes both from here.
"""

from __future__ import annotations

import os
import threading
import weakref
from typing import Any, Callable, Optional

from velesdb_common._binding import load_binding
from velesdb_common.memory import next_event_timestamp, open_event_clock

_LOCK = threading.RLock()
_DATABASES: "weakref.WeakValueDictionary[str, Any]" = weakref.WeakValueDictionary()
_SERVICES: "weakref.WeakValueDictionary[str, Any]" = weakref.WeakValueDictionary()
_MEMORIES: "weakref.WeakValueDictionary[str, SharedAgentMemory]" = weakref.WeakValueDictionary()
# What each open handle was opened with: a second user that asks for
# something else cannot have it, the handle is open already.
_OPENED_WITH: "weakref.WeakKeyDictionary[Any, Any]" = weakref.WeakKeyDictionary()
# A graph collection keeps the engine handle open after the Python
# ``Database`` is gone; holding the ``Database`` for as long as the graph
# lives keeps the registry's entry in step with the engine's lock.
_KEPT_FOR: "weakref.WeakKeyDictionary[Any, Any]" = weakref.WeakKeyDictionary()


def database_key(path: Any) -> str:
    """The registry's key for ``path``: resolved, so two spellings are one."""
    return os.path.realpath(os.fspath(path))


class _SharedHandle:
    """A weak-referenceable stand-in for a binding object that is not one.

    ``velesdb.MemoryService`` cannot be weakly referenced, so the registry
    could never let go of it. Users hold this instead; it forwards every
    attribute to the service and dies with its last user.
    """

    __slots__ = ("_target", "__weakref__")

    def __init__(self, target: Any) -> None:
        object.__setattr__(self, "_target", target)

    def __getattr__(self, name: str) -> Any:
        return getattr(self._target, name)

    def __repr__(self) -> str:
        return repr(self._target)


def _refuse_other_settings(path: Any, what: str, asked: Any, handle: Any) -> None:
    opened_with = _OPENED_WITH.get(handle)
    if asked is not None and asked != opened_with:
        raise ValueError(
            f"The database at {os.fspath(path)!r} is already open in this process "
            f"with another {what}: a database is opened once per process, so "
            f"give the {what} to the first store that opens it, or the same one "
            "to each"
        )


def _shared(
    registry: Any, path: Any, what: str, asked: Any, opener: Callable[[], Any]
) -> Any:
    key = database_key(path)
    with _LOCK:
        handle = registry.get(key)
        if handle is not None:
            _refuse_other_settings(path, what, asked, handle)
            return handle
        handle = opener()
        registry[key] = handle
        _OPENED_WITH[handle] = asked
        return handle


def open_database(path: Any, config: Any = None) -> Any:
    """The process's ``velesdb.Database`` on ``path``, opened on first use.

    Args:
        path: The database directory.
        config: Optional ``velesdb.VelesConfigOptions``, handed to the
            binding verbatim when this call opens the database. ``None``
            asks for nothing: an open handle is returned as it is.

    Returns:
        The ``velesdb.Database`` every user of ``path`` in this process shares.

    Raises:
        ValueError: ``config`` is given and the database is already open
            with another one (or with none).
    """

    def _open() -> Any:
        database = load_binding().Database
        return database(path) if config is None else database(path, config=config)

    return _shared(_DATABASES, path, "engine configuration", config, _open)


def open_memory_service(path: Any, **options: Any) -> Any:
    """The process's ``velesdb.MemoryService`` on ``path``, opened on first use.

    Args:
        path: The memory's database directory.
        **options: ``MemoryService`` keywords (``embedder=...``), used when
            this call opens the service.

    Returns:
        A stand-in that forwards to the one ``MemoryService`` of ``path``;
        the service is closed when its last user goes.

    Raises:
        ValueError: ``options`` are given and the service is already open
            with other ones.
    """

    def _open() -> Any:
        return _SharedHandle(load_binding().MemoryService(path, **options))

    return _shared(_SERVICES, path, "set of options", options or None, _open)


class SharedAgentMemory:
    """The one agent memory of a database handle, and the clock of its events.

    ``memory`` is the binding's ``AgentMemory``; ``database`` is the handle
    it belongs to, held for as long as this object lives. The clock is
    shared too: every memory that writes episodic events on the database
    stamps through :meth:`next_timestamp`, so no two events tie and none
    sorts before one recorded earlier.
    """

    def __init__(self, database: Any, dimension: int) -> None:
        self.database = database
        self.dimension = dimension
        self.memory = database.agent_memory(dimension=dimension)
        self._last = 0
        self._clock_lock = threading.Lock()

    def open_clock(self) -> None:
        """Start the clock after the newest stored event, for a new user.

        :func:`velesdb_common.open_event_clock` reads the store (and warns
        for one stamped in milliseconds); the clock never moves back.
        """
        newest = open_event_clock(self.memory.episodic)
        with self._clock_lock:
            self._last = max(self._last, newest)

    def restart_clock(self) -> None:
        """Set the clock to the newest stored event, after events were deleted."""
        newest = open_event_clock(self.memory.episodic)
        with self._clock_lock:
            self._last = newest

    def next_timestamp(self) -> int:
        """The stamp of the next event: :func:`velesdb_common.next_event_timestamp`."""
        with self._clock_lock:
            self._last = next_event_timestamp(self._last)
            return self._last


def open_agent_memory(path: Any, *, dimension: int, config: Any = None) -> SharedAgentMemory:
    """The process's agent memory on ``path``, created on first use.

    Args:
        path: The database directory.
        dimension: The memory's embedding dimension.
        config: As for :func:`open_database`.

    Returns:
        The :class:`SharedAgentMemory` every memory on ``path`` shares; it
        holds the database handle, and both are released with its last user.

    Raises:
        ValueError: the memory is open with another dimension, or the
            database with another ``config``.
    """
    key = database_key(path)
    with _LOCK:
        shared: Optional[SharedAgentMemory] = _MEMORIES.get(key)
        if shared is None:
            shared = SharedAgentMemory(open_database(path, config), dimension)
            _MEMORIES[key] = shared
            return shared
    open_database(path, config)  # refuses another configuration
    if shared.dimension != dimension:
        raise ValueError(
            f"The agent memory at {os.fspath(path)!r} is open in this process with "
            f"dimension {shared.dimension}, and dimension {dimension} was asked: "
            "every memory on a database shares one agent memory, so give them the "
            "same dimension"
        )
    return shared


def keep_database_for(user: Any, database: Any) -> Any:
    """Hold ``database`` for as long as ``user`` — a collection of its — lives."""
    _KEPT_FOR[user] = database
    return user


__all__ = [
    "SharedAgentMemory",
    "database_key",
    "keep_database_for",
    "open_agent_memory",
    "open_database",
    "open_memory_service",
]
