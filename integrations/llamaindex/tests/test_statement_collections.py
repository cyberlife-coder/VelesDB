"""The VelesQL methods read the store's collection and no other (review r2 M3)."""

from __future__ import annotations

import pytest

from conftest import text_node


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node("a", cat="a"), text_node("b", cat="b")])
    other = built._get_db().create_collection("other", dimension=8, metric="cosine")
    other.upsert([{"id": 99, "vector": [1.0] + [0.0] * 7, "payload": {"text": "OTHER", "cat": "a"}}])
    return built


@pytest.mark.parametrize(
    "call",
    [
        lambda s: s.velesql("SELECT * FROM docs JOIN other ON docs.id = other.id"),
        lambda s: s.velesql("SELECT * FROM docs UNION SELECT * FROM other"),
        lambda s: s.aggregate("SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM other"),
        lambda s: s.velesql("MATCH (a) RETURN a LIMIT 2", {"_collection": "other"}),
        lambda s: s.match_query("MATCH (a) RETURN a LIMIT 2", params={"_collection": "other"}),
        lambda s: s.explain("SELECT * FROM other"),
    ],
    ids=["join", "union", "aggregate-union", "velesql-param", "match-param", "explain-from"],
)
def test_another_collection_is_refused_by_every_method(store, call):
    with pytest.raises(ValueError, match="this store's collection 'docs'"):
        call(store)
