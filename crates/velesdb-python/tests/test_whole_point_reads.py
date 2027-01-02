"""A point read from a collection is the whole point.

``get`` and ``scroll`` left the sparse vectors out, so a point read and
upserted again lost them; and ``upsert_bulk``, ``upsert_metadata`` and the
``sparse_vectors`` key dropped the ones they were given without a word.
"""

import numpy as np
import pytest
from conftest import _SKIP_NO_BINDINGS

pytestmark = _SKIP_NO_BINDINGS

try:
    from velesdb import Database
except (ImportError, AttributeError):
    Database = None  # type: ignore[assignment,misc]

DENSE = [0.5, 0.5]
NAMED = {"": {7: 1.5}, "title": {3: 0.5, 9: 2.0}}


@pytest.fixture
def db(tmp_path):
    return Database(str(tmp_path))


def _whole(point):
    return {**point, "vector": list(point["vector"])}


@pytest.mark.parametrize("write", ["upsert", "upsert_bulk"])
def test_a_point_read_and_written_again_keeps_its_sparse_vectors(db, write):
    docs = db.create_collection("docs", dimension=2)
    sent = {"id": 1, "vector": DENSE, "payload": {"t": "a"}, "sparse_vectors": NAMED}
    getattr(docs, write)([sent, {"id": 2, "vector": DENSE}])

    read, bare = docs.get([1, 2])
    assert _whole(read) == sent
    assert "sparse_vectors" not in bare
    (page,) = docs.scroll()
    assert [_whole(point) for point in page] == [_whole(read), _whole(bare)]

    getattr(docs, write)([read])
    assert _whole(docs.get([1])[0]) == sent
    hits = docs.search(sparse_vector={3: 1.0}, sparse_index_name="title", top_k=5)
    assert [hit["id"] for hit in hits] == [1]


@pytest.mark.parametrize("write", ["upsert", "upsert_bulk"])
def test_an_upsert_removes_what_the_point_does_not_carry(db, write):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert([{"id": 1, "vector": DENSE, "payload": {"t": "a"}, "sparse_vectors": NAMED}])
    getattr(docs, write)([{"id": 1, "vector": DENSE}])
    assert _whole(docs.get([1])[0]) == {"id": 1, "vector": DENSE, "payload": None}


def test_vectors_written_alone_keep_the_rest_of_the_point(db):
    docs = db.create_collection("docs", dimension=2, metric="dot")
    docs.upsert([{"id": 1, "vector": DENSE, "payload": {"t": "a"}, "sparse_vectors": NAMED}])
    vectors = np.array([[1.0, 0.0]], dtype=np.float32)

    docs.upsert_bulk_numpy(vectors, [1])
    (point,) = docs.get([1])
    assert list(point["vector"]) == [1.0, 0.0]
    assert (point["payload"], point["sparse_vectors"]) == ({"t": "a"}, NAMED)

    docs.upsert_bulk_numpy(vectors, [1], [None])
    (point,) = docs.get([1])
    assert (point["payload"], point["sparse_vectors"]) == (None, NAMED)


@pytest.mark.parametrize("key", ["sparse_vector", "sparse_vectors"])
def test_either_key_takes_vectors_by_index_name(db, key):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert([{"id": 1, "vector": DENSE, key: NAMED}])
    assert docs.get([1])[0]["sparse_vectors"] == NAMED


def test_a_name_given_twice_takes_the_named_one(db):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert(
        [
            {
                "id": 1,
                "vector": DENSE,
                "sparse_vector": {7: 1.0},
                "sparse_vectors": {"": {8: 1.0}},
            }
        ]
    )
    assert docs.get([1])[0]["sparse_vectors"] == {"": {8: 1.0}}


def test_a_metadata_row_keeps_the_sparse_vectors_it_is_written_with(db):
    rows = db.create_metadata_collection("rows")
    rows.upsert_metadata([{"id": 1, "payload": {"t": "a"}, "sparse_vector": {7: 1.5}}])
    assert rows.get([1])[0]["sparse_vectors"] == {"": {7: 1.5}}


def test_a_payload_write_refuses_a_sparse_vector(db):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert([{"id": 1, "vector": DENSE, "sparse_vector": {7: 1.5}}])
    with pytest.raises(ValueError, match="VELES-014"):
        docs.upsert_metadata([{"id": 1, "payload": {}, "sparse_vector": {7: 1.0}}])
    docs.upsert_metadata([{"id": 1, "payload": {"t": "b"}}])
    (point,) = docs.get([1])
    assert point["payload"] == {"t": "b"}
    assert point["sparse_vectors"] == {"": {7: 1.5}}


@pytest.mark.parametrize("value", [3, {"title": 3}, {"title": {"a": 1.0}}])
def test_a_malformed_value_is_refused(db, value):
    docs = db.create_collection("docs", dimension=2)
    with pytest.raises(ValueError, match="sparse_vector"):
        docs.upsert([{"id": 1, "vector": DENSE, "sparse_vectors": value}])
    assert docs.get([1]) == [None]


@pytest.mark.parametrize("backend", ["pandas", "polars"])
def test_a_dataframe_read_and_upserted_again_keeps_the_sparse_vectors(db, backend):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert(
        [
            {"id": 1, "vector": DENSE, "payload": {"t": "a"}, "sparse_vectors": NAMED},
            {"id": 2, "vector": DENSE, "payload": {"t": "b", "sparse_vectors": "x"}},
        ]
    )
    (frame,) = docs.scroll(as_dataframe=True, backend=backend)
    assert set(frame.columns) == {"id", "vector", "t", "payload_sparse_vectors", "sparse_vectors"}

    docs.delete([1, 2])
    docs.upsert_from_dataframe(frame)
    first, second = docs.get([1, 2])
    assert first["sparse_vectors"] == NAMED
    assert "sparse_vectors" not in second


@pytest.mark.parametrize("backend", ["pandas", "polars"])
@pytest.mark.parametrize("field", ["sparse_vector", "sparse_vectors"])
def test_a_payload_field_is_not_taken_for_a_sparse_vector(db, backend, field):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert([{"id": 1, "vector": DENSE, "payload": {field: "note"}}])
    (frame,) = docs.scroll(as_dataframe=True, backend=backend)

    docs.upsert_from_dataframe(frame)

    (point,) = docs.get([1])
    assert point["payload"] == {f"payload_{field}": "note"}
    assert "sparse_vectors" not in point


def test_a_batch_without_sparse_vectors_has_no_column_for_them(db):
    docs = db.create_collection("docs", dimension=2)
    docs.upsert([{"id": 1, "vector": DENSE}])
    (frame,) = docs.scroll(as_dataframe=True)
    assert "sparse_vectors" not in frame.columns
