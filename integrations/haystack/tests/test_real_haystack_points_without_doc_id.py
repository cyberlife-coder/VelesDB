"""A point written outside the store has one document id, on every path.

Before: a point without the ``_doc_id`` payload field was read back as
document id ``"777"`` and ``delete_documents(["777"])`` reached it, but a
filter on ``id`` selected on the payload field: ``id == "777"`` found
nothing and ``id != "777"`` found it (review L9). The engine's filter has no
point-id field, so a filter on ``id`` is refused on such a collection
instead of answering wrong.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402


@pytest.fixture
def store(make_store):
    built = make_store()
    built.write_documents([Document(id="a", content="alpha", embedding=embed("alpha"))])
    raw = built._get_db().get_collection("docs")
    raw.upsert([{"id": 777, "vector": embed("raw"), "payload": {"content": "raw"}}])
    return built


def test_the_point_reads_under_its_point_id(store):
    assert sorted(d.id for d in store.filter_documents()) == ["777", "a"]


def test_delete_by_id_reaches_it(store):
    store.delete_documents(["777"])

    assert [d.id for d in store.filter_documents()] == ["a"]


@pytest.mark.parametrize(
    "filters",
    [
        {"field": "id", "operator": "==", "value": "777"},
        {"field": "id", "operator": "!=", "value": "777"},
        {"operator": "OR", "conditions": [{"field": "id", "operator": "in", "value": ["777"]}]},
    ],
)
@pytest.mark.parametrize("method", ["filter_documents", "embedding_retrieval"])
def test_a_filter_on_id_is_refused_not_answered_wrong(store, filters, method):
    with pytest.raises(ValueError) as refusal:
        if method == "filter_documents":
            store.filter_documents(filters)
        else:
            store.embedding_retrieval(embed("raw"), filters=filters)

    from haystack.errors import FilterError

    message = str(refusal.value)
    assert "'_doc_id'" in message and "point id" in message
    assert isinstance(refusal.value, FilterError)


def test_a_filter_on_another_field_still_runs(store):
    found = store.filter_documents({"field": "content", "operator": "==", "value": "raw"})

    assert [d.id for d in found] == ["777"]


def test_a_filter_on_id_runs_when_every_point_carries_its_id(make_store):
    built = make_store()
    built.write_documents([Document(id=k, content=k, embedding=embed(k)) for k in ("a", "b")])

    assert [d.id for d in built.filter_documents({"field": "id", "operator": "==", "value": "b"})] == ["b"]
