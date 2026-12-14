"""Tests for VelesConfigOptions pass-through to velesdb.Database.

Covers issue #1549: every entry point that opens a ``velesdb.Database``
must accept an optional ``config`` and forward it verbatim, while the
no-config path must keep calling ``velesdb.Database(path)`` exactly as
before.

Run with: pytest tests/test_config_passthrough.py -v
"""

from typing import Any, List, Tuple

import pytest

try:
    import velesdb
    from llamaindex_velesdb import VelesDBVectorStore
    from llamaindex_velesdb.graph_loader import GraphLoader
    from llamaindex_velesdb.graph_retriever import GraphRetriever
    from llamaindex_velesdb.memory import (
        VelesDBChatMemory,
        VelesDBEpisodicMemory,
        VelesDBProceduralMemory,
        VelesDBSemanticMemory,
    )
except ImportError:
    pytest.skip("Dependencies not installed", allow_module_level=True)


class _EmptyEpisodicStore:
    """An episodic store holding no event (a memory reads it when opened)."""

    def recent(self, limit: int = 10) -> list:
        return []


class _FakeAgentMemory:
    """Minimal stand-in for the agent memory service."""

    def __init__(self) -> None:
        self.episodic = _EmptyEpisodicStore()
        self.semantic = object()
        self.procedural = object()


class _RecordingDatabase:
    """Recording fake for ``velesdb.Database`` capturing constructor calls."""

    calls: List[Tuple[tuple, dict]] = []

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        type(self).calls.append((args, kwargs))

    def agent_memory(self, dimension: int = 384) -> _FakeAgentMemory:
        return _FakeAgentMemory()

    def get_graph_collection(self, name: str) -> Any:
        # Weak-referenceable, as the binding's graph collection is: the
        # database handle is kept for as long as the graph lives.
        return _FakeAgentMemory()


@pytest.fixture
def recording_db(monkeypatch):
    """Patch velesdb.Database with a recording fake and reset its call log."""
    _RecordingDatabase.calls = []
    monkeypatch.setattr(velesdb, "Database", _RecordingDatabase)
    return _RecordingDatabase


@pytest.fixture
def config() -> Any:
    """A real VelesConfigOptions instance (opaque pass-through payload)."""
    return velesdb.VelesConfigOptions()


class TestVectorStoreConfigPassthrough:
    """VelesDBVectorStore forwards config to velesdb.Database."""

    def test_config_forwarded_to_database(self, tmp_path, recording_db, config):
        store = VelesDBVectorStore(path=str(tmp_path), config=config)
        store._get_db()
        assert recording_db.calls == [((store.path,), {"config": config})]

    def test_no_config_call_unchanged(self, tmp_path, recording_db):
        store = VelesDBVectorStore(path=str(tmp_path))
        store._get_db()
        assert recording_db.calls == [((store.path,), {})]


class TestMemoryConfigPassthrough:
    """All four memory classes forward config to velesdb.Database."""

    @pytest.mark.parametrize(
        "memory_cls",
        [
            VelesDBSemanticMemory,
            VelesDBEpisodicMemory,
            VelesDBChatMemory,
            VelesDBProceduralMemory,
        ],
    )
    def test_config_forwarded_to_database(
        self, tmp_path, recording_db, config, memory_cls
    ):
        memory_cls(db_path=str(tmp_path), config=config)
        assert recording_db.calls == [((str(tmp_path),), {"config": config})]

    @pytest.mark.parametrize(
        "memory_cls",
        [
            VelesDBSemanticMemory,
            VelesDBEpisodicMemory,
            VelesDBChatMemory,
            VelesDBProceduralMemory,
        ],
    )
    def test_no_config_call_unchanged(self, tmp_path, recording_db, memory_cls):
        memory_cls(db_path=str(tmp_path))
        assert recording_db.calls == [((str(tmp_path),), {})]


class _StoreWithoutGetDb:
    """Fake vector store lacking _get_db, forcing the open_native_graph path."""

    def __init__(self, path: str, config: Any = None) -> None:
        self._path = path
        self._config = config


class _FakeIndex:
    """Fake VectorStoreIndex exposing only a vector store."""

    def __init__(self, vector_store: Any) -> None:
        self._vector_store = vector_store


class TestGraphRetrieverConfigPassthrough:
    """GraphRetriever's path fallback forwards the store's config."""

    def test_config_forwarded_to_database(self, tmp_path, recording_db, config):
        store = _StoreWithoutGetDb(str(tmp_path), config=config)
        GraphRetriever(
            index=_FakeIndex(store),
            mode="native",
            graph_collection_name="kg",
        )
        assert recording_db.calls == [((str(tmp_path),), {"config": config})]

    def test_no_config_call_unchanged(self, tmp_path, recording_db):
        store = _StoreWithoutGetDb(str(tmp_path))
        GraphRetriever(
            index=_FakeIndex(store),
            mode="native",
            graph_collection_name="kg",
        )
        assert recording_db.calls == [((str(tmp_path),), {})]


class TestGraphLoaderConfigPassthrough:
    """GraphLoader reuses the vector store's config for the native graph DB."""

    def test_config_forwarded_to_database(self, tmp_path, recording_db, config):
        store = VelesDBVectorStore(path=str(tmp_path), config=config)
        recording_db.calls = []
        GraphLoader(store, graph_collection_name="kg")
        assert recording_db.calls == [((store.path,), {"config": config})]

    def test_no_config_call_unchanged(self, tmp_path, recording_db):
        store = VelesDBVectorStore(path=str(tmp_path))
        recording_db.calls = []
        GraphLoader(store, graph_collection_name="kg")
        assert recording_db.calls == [((store.path,), {})]


class TestGraphRetrieverOneCallShape:
    """The path fallback calls ``open_native_graph`` one way, with the store's
    config or ``None``: this package requires a ``velesdb-common`` that takes
    ``config``, so no second call shape is kept for one that does not."""

    def test_no_config_is_handed_over_as_none(self, tmp_path, monkeypatch):
        import llamaindex_velesdb.graph_retriever as gr

        calls = []

        def recording(db_path, collection_name, config="not passed"):
            calls.append((db_path, collection_name, config))
            return object()

        monkeypatch.setattr(gr, "open_native_graph", recording)
        GraphRetriever(
            index=_FakeIndex(_StoreWithoutGetDb(str(tmp_path))),
            mode="native",
            graph_collection_name="kg",
        )
        assert calls == [(str(tmp_path), "kg", None)]
