"""A scroll that names no page size pages within the result ceiling.

A default is not a request: with ``search.max_results`` below the default
page of 100, ``scroll()`` and ``scroll_batch()`` without a ``batch_size``
read pages of the ceiling, while an explicit ``batch_size`` above it is
refused with the ceiling's ``VELES-027``.
"""

from __future__ import annotations

import pytest

from conftest import _SKIP_NO_BINDINGS

pytestmark = _SKIP_NO_BINDINGS


def _capped_collection(path, cap: int, rows: int):
    from velesdb import Database, SearchConfigOptions, VelesConfigOptions

    config = VelesConfigOptions(search=SearchConfigOptions(max_results=cap))
    db = Database(str(path), config=config)
    col = db.create_collection("c", dimension=4)
    col.upsert(
        [{"id": i, "vector": [1.0, float(i), 0.5, 0.25]} for i in range(1, rows + 1)]
    )
    return db, col


def test_scroll_without_a_batch_size_pages_within_the_ceiling(tmp_path):
    _db, col = _capped_collection(tmp_path, 50, 120)
    assert [len(batch) for batch in col.scroll()] == [50, 50, 20]
    points, cursor = col.scroll_batch()
    assert len(points) == 50
    assert cursor == 50


def test_an_explicit_batch_size_above_the_ceiling_is_refused(tmp_path):
    _db, col = _capped_collection(tmp_path, 50, 120)
    with pytest.raises(Exception, match=r"VELES-027.*search\.max_results"):
        list(col.scroll(batch_size=51))
    with pytest.raises(Exception, match=r"VELES-027.*search\.max_results"):
        col.scroll_batch(batch_size=51)
    with pytest.raises(ValueError):
        col.scroll(batch_size=0)


def test_a_graph_scroll_without_a_batch_size_pages_within_the_ceiling(tmp_path):
    db, _col = _capped_collection(tmp_path, 50, 1)
    graph = db.create_graph_collection("g")
    graph.upsert_node_payloads(
        [{"id": i, "payload": {"n": i}} for i in range(1, 121)]
    )
    for page in (graph.scroll_batch(), graph.scroll_batch(batch_size=None)):
        points, cursor = page
        assert len(points) == 50
        assert cursor == 50
    with pytest.raises(Exception, match=r"VELES-027.*search\.max_results"):
        graph.scroll_batch(batch_size=51)
