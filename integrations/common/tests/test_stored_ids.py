"""One rule for the id a stored point stands for, and for selecting it by filter."""

from __future__ import annotations

import pytest

from velesdb_common.filters import any_of, as_filter, compare, fields_read, negate
from velesdb_common.ids import point_id, refuse_filtered_ids_without_field, stored_id


def test_the_payload_field_is_the_id():
    assert stored_id({"id": 5, "payload": {"node_id": "abc"}}, "node_id") == "abc"


def test_a_point_without_it_is_its_point_id_which_point_id_reaches_again():
    read = stored_id({"id": 777, "payload": {"text": "x"}}, "node_id")

    assert read == "777" and point_id(read) == 777
    assert stored_id({"id": 9}, "_doc_id") == "9"


def test_fields_read_walks_every_branch():
    engine = as_filter(any_of([compare("eq", "a", 1, exact=False), negate(compare("eq", "b", 2, exact=True))]))

    assert fields_read(engine) == {"a", "b"}
    assert fields_read(None) == set()


class _Collection:
    def __init__(self, points):
        self.points = points
        self.asked = []

    def scroll_batch(self, cursor, size, filter):
        self.asked.append((cursor, size, filter))
        return self.points[:size], None


def test_a_filter_on_ids_is_refused_where_a_point_lacks_the_field():
    collection = _Collection([{"id": 777, "payload": {}}])

    with pytest.raises(ValueError, match=r"Point 777 .* no '_doc_id' field"):
        refuse_filtered_ids_without_field(collection, "_doc_id")

    assert collection.asked == [(None, 1, {"condition": {"type": "is_null", "field": "_doc_id"}})]


def test_it_runs_where_every_point_carries_the_field():
    refuse_filtered_ids_without_field(_Collection([]), "_doc_id")
