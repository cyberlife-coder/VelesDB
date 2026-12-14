"""``VelesDBEmbeddingRetriever`` passes each argument it holds to the store.

Two arguments of the dense retriever were not pinned by any test: removing
the ``filters`` given to ``run`` (so that the construction filters always
applied) or the ``scale_score`` set at construction (so that scores were
always scaled) left the suite green.
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from haystack_velesdb import VelesDBEmbeddingRetriever  # noqa: E402

NORTH = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
EAST = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
GROUP = {"x": {"field": "meta.group", "operator": "==", "value": "x"},
         "y": {"field": "meta.group", "operator": "==", "value": "y"}}


@pytest.fixture
def store(make_store):
    store = make_store()
    store.write_documents([
        Document(id="north", content="north", embedding=NORTH, meta={"group": "x"}),
        Document(id="east", content="east", embedding=EAST, meta={"group": "y"}),
    ])
    return store


def test_the_filters_given_to_run_replace_the_construction_filters(store):
    retriever = VelesDBEmbeddingRetriever(document_store=store, filters=GROUP["x"])

    by_default = retriever.run(query_embedding=NORTH)["documents"]
    by_run = retriever.run(query_embedding=NORTH, filters=GROUP["y"])["documents"]

    assert [doc.id for doc in by_default] == ["north"]
    assert [doc.id for doc in by_run] == ["east"]


def test_scale_score_false_returns_the_raw_cosine(store):
    raw = VelesDBEmbeddingRetriever(document_store=store, scale_score=False)
    scaled = VelesDBEmbeddingRetriever(document_store=store)

    raw_scores = {doc.id: doc.score for doc in raw.run(query_embedding=NORTH)["documents"]}
    scaled_scores = {doc.id: doc.score for doc in scaled.run(query_embedding=NORTH)["documents"]}

    assert raw_scores == pytest.approx({"north": 1.0, "east": 0.0}, abs=1e-6)
    assert scaled_scores == pytest.approx({"north": 1.0, "east": 0.5}, abs=1e-6)
