"""A metric alias core reads is accepted by the store, as the binding accepts it."""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402

from .conftest import embed  # noqa: E402


def _docs(*names: str):
    return [Document(id=name, content=name, embedding=embed(name)) for name in names]


@pytest.mark.parametrize("alias, canonical", [("l2", "euclidean"), ("ip", "dot"), ("COSINE", "cosine")])
def test_the_store_creates_the_collection_core_would(make_store, alias, canonical):
    store = make_store(metric=alias)
    store.write_documents(_docs("alpha", "beta"))

    assert store._get_collection().info()["metric"] == canonical
    assert store.to_dict()["init_parameters"]["metric"] == canonical


def test_a_distance_alias_ranks_as_its_metric_does(make_store):
    store = make_store(metric="l2")
    store.write_documents(_docs("alpha", "beta", "gamma"))

    hits = store.embedding_retrieval(embed("alpha"), top_k=3)

    assert hits[0].id == "alpha"
    assert [d.score for d in hits] == sorted((d.score for d in hits), reverse=True)


def test_an_unknown_metric_is_still_refused(make_store):
    with pytest.raises(ValueError, match="Invalid metric"):
        make_store(metric="manhattan")
