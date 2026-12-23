"""``CollectionAdminMixin.enable_streaming`` and the request it keeps."""

from __future__ import annotations

from typing import Any, List, Optional

from velesdb_common.collection_admin import CollectionAdminMixin


class _Collection:
    def __init__(self) -> None:
        self.enabled: List[Any] = []

    def enable_streaming(self, config: Any = None) -> None:
        self.enabled.append(config)


class _Store(CollectionAdminMixin):
    """A host with the attributes the mixin reads; no database behind it."""

    def __init__(self, stored: Optional[_Collection] = None) -> None:
        self._collection = stored
        self._streaming = None

    def _open_existing_collection(self) -> Any:
        return self._collection


def test_enable_streaming_enables_the_stored_collection():
    stored = _Collection()
    store = _Store(stored)

    store.enable_streaming("config")

    assert stored.enabled == ["config"]


def test_without_a_collection_the_request_is_kept_for_the_first_streaming_insert():
    store = _Store()
    store.enable_streaming()
    created = _Collection()

    assert store._with_streaming(created) is created
    assert created.enabled == [None]


def test_a_collection_is_enabled_once_per_request():
    stored = _Collection()
    store = _Store(stored)
    store.enable_streaming()

    store._with_streaming(stored)
    store._with_streaming(stored)

    assert stored.enabled == [None]


def test_a_second_request_replaces_the_configuration():
    stored = _Collection()
    store = _Store(stored)

    store.enable_streaming("first")
    store.enable_streaming("second")

    assert stored.enabled == ["first", "second"]


def test_without_a_request_nothing_is_enabled():
    stored = _Collection()

    assert _Store(stored)._with_streaming(stored) is stored
    assert stored.enabled == []
