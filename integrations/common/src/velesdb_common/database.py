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
"""

from __future__ import annotations

import os
import threading
import weakref
from typing import Any, Callable

from velesdb_common._binding import load_binding

_LOCK = threading.RLock()
_DATABASES: "weakref.WeakValueDictionary[str, Any]" = weakref.WeakValueDictionary()
_SERVICES: "weakref.WeakValueDictionary[str, Any]" = weakref.WeakValueDictionary()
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


def keep_database_for(user: Any, database: Any) -> Any:
    """Hold ``database`` for as long as ``user`` — a collection of its — lives."""
    _KEPT_FOR[user] = database
    return user


__all__ = ["database_key", "keep_database_for", "open_database", "open_memory_service"]
