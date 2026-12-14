"""Every numeric argument of the store and the retrievers is read at construction, by name.

Before (review r3 M2 audit): the retrievers kept ``top_k`` as given and the
first ``run`` refused it; the store kept ``embedding_dim`` as given
(``True`` reached the engine as a dimension).
"""

from __future__ import annotations

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

NOT_AN_INTEGER = [True, 2.0, "2"]


def _retrievers():
    from haystack_velesdb import (
        VelesDBEmbeddingRetriever,
        VelesDBHybridRetriever,
        VelesDBSparseEmbeddingRetriever,
    )

    return [VelesDBEmbeddingRetriever, VelesDBSparseEmbeddingRetriever, VelesDBHybridRetriever]


@pytest.mark.parametrize("value", NOT_AN_INTEGER + [0, -1])
def test_the_store_reads_embedding_dim(make_store, value):
    with pytest.raises((TypeError, ValueError), match="embedding_dim"):
        make_store(embedding_dim=value)


@pytest.mark.parametrize("value", NOT_AN_INTEGER + [0, -1])
def test_the_store_reads_scroll_limit(make_store, value):
    with pytest.raises((TypeError, ValueError), match="scroll_limit"):
        make_store(scroll_limit=value)


@pytest.mark.parametrize("index", range(3))
@pytest.mark.parametrize("value", NOT_AN_INTEGER + [-1])
def test_a_retriever_reads_top_k_at_construction(make_store, index, value):
    with pytest.raises((TypeError, ValueError), match="top_k"):
        _retrievers()[index](document_store=make_store(), top_k=value)


@pytest.mark.parametrize("index", range(3))
def test_a_retriever_keeps_a_top_k_of_zero(make_store, index):
    assert _retrievers()[index](document_store=make_store(), top_k=0)._top_k == 0
