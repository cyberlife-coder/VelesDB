"""The VelesQL methods read the store's collection and no other (review r2 M3)."""

from __future__ import annotations

import pytest


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["alpha", "beta"], metadatas=[{"cat": "a"}, {"cat": "b"}], ids=["1", "2"])
    other = built.client.create_collection("other", dimension=8, metric="cosine")
    other.upsert([{"id": 99, "vector": [1.0] + [0.0] * 7, "payload": {"text": "OTHER", "cat": "a"}}])
    return built


@pytest.mark.parametrize(
    "call",
    [
        lambda s: s.query("SELECT * FROM docs JOIN other ON docs.id = other.id"),
        lambda s: s.query("SELECT * FROM docs UNION SELECT * FROM other"),
        lambda s: s.aggregate("SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM other"),
        lambda s: s.query("MATCH (a) RETURN a LIMIT 2", {"_collection": "other"}),
        lambda s: s.match_query("MATCH (a) RETURN a LIMIT 2", params={"_collection": "other"}),
        lambda s: s.explain("SELECT * FROM other"),
        lambda s: s.explain("SELECT * FROM docs JOIN other ON docs.id = other.id"),
    ],
    ids=["join", "union", "aggregate-union", "query-param", "match-param", "explain-from", "explain-join"],
)
def test_another_collection_is_refused_by_every_method(store, call):
    with pytest.raises(ValueError, match="this store's collection 'docs'"):
        call(store)


def test_the_own_collection_still_reads(store):
    assert sorted(d.id for d in store.query("SELECT * FROM docs LIMIT 5")) == ["1", "2"]
    assert store.explain("SELECT * FROM docs")
