"""A collection object kept across the delete of its collection writes nothing.

Each write through it raises `CollectionDroppedError` (`VELES-040`), and a
collection created again under the name keeps its files byte for byte.
"""

from __future__ import annotations

import os

import pytest
import velesdb
from velesdb import CollectionDroppedError, DatabaseLockedError, StreamingIngestConfig

pytestmark = pytest.mark.skipif(velesdb is None, reason="velesdb not built")


def _files(directory: str) -> dict[str, bytes]:
    """Every file under `directory`, with its bytes."""
    out = {}
    for root, _dirs, names in os.walk(directory):
        for name in names:
            path = os.path.join(root, name)
            with open(path, "rb") as handle:
                out[os.path.relpath(path, directory)] = handle.read()
    return out


def _point(point_id: int, dimension: int) -> dict:
    return {"id": point_id, "vector": [0.5] * dimension, "payload": {"n": point_id}}


WRITES = [
    ("upsert", lambda c: c.upsert([_point(9, 4)])),
    ("upsert_metadata", lambda c: c.upsert_metadata([{"id": 9, "payload": {"m": 1}}])),
    ("delete", lambda c: c.delete([1])),
    ("create_index", lambda c: c.create_index("m")),
    ("stream_insert", lambda c: c.stream_insert([_point(9, 4)])),
    ("flush", lambda c: c.flush()),
    ("flush_full", lambda c: c.flush_full()),
]


@pytest.mark.parametrize("name,write", WRITES, ids=[name for name, _ in WRITES])
def test_a_kept_collection_object_writes_nothing_after_a_delete(tmp_path, name, write):
    db = velesdb.Database(str(tmp_path))
    old = db.create_collection("c", dimension=4)
    old.upsert([_point(i, 4) for i in (1, 2, 3)])
    db.delete_collection("c")
    new = db.create_collection("c", dimension=8, metric="euclidean")
    new.upsert([_point(i, 8) for i in (100, 101)])
    new.flush()
    before = _files(str(tmp_path / "c"))

    with pytest.raises(CollectionDroppedError) as refused:
        write(old)

    assert "VELES-040" in str(refused.value), name
    assert _files(str(tmp_path / "c")) == before, name
    assert db.get_collection("c").info()["dimension"] == 8


def test_a_kept_collection_object_keeps_its_database_open(tmp_path):
    db = velesdb.Database(str(tmp_path))
    kept = db.create_collection("c", dimension=4)
    del db

    with pytest.raises(DatabaseLockedError):
        velesdb.Database(str(tmp_path))

    kept.upsert([_point(1, 4)])
    kept.enable_streaming(StreamingIngestConfig(flush_interval_ms=3_600_000))
    kept.stream_insert([_point(i, 4) for i in (2, 3)])
    del kept
    db = velesdb.Database(str(tmp_path))
    assert len(db.get_collection("c").get([1, 2, 3])) == 3, "queued points too"
