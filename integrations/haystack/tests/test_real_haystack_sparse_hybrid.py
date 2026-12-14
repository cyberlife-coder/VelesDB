"""Sparse and hybrid retrieval, as Haystack components, against the real engine.

The README said a document's sparse vector was written "for later hybrid
retrieval", and no Haystack path could read it: ``embedding_retrieval`` takes
a dense vector only. The store now has ``sparse_embedding_retrieval`` (the
sparse index alone) and ``hybrid_retrieval`` (dense and sparse, fused by the
engine), and each has its component, run here in a real ``Pipeline``.
"""

from __future__ import annotations

import math

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack import Pipeline  # noqa: E402
from haystack.dataclasses import Document, SparseEmbedding  # noqa: E402

# Exactly representable in float32: embeddings read back compare equal.
NORTH = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
EAST = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
BETWEEN = [0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
NEAR_EAST = [0.25, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
NEARER_EAST = [0.125, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]


def _sparse(mapping):
    return SparseEmbedding(indices=list(mapping), values=list(mapping.values()))


def _corpus():
    """``dense`` is closest to NORTH and shares no sparse term with the query;
    ``sparse`` matches the query's terms best and points EAST, last of all
    by vector; ``both`` is second in each ranking, which the fusion puts
    first. The two fillers have no sparse vector."""
    return [
        Document(id="dense", content="dense", meta={"kind": "a"}, embedding=NORTH,
                 sparse_embedding=_sparse({1: 1.0})),
        Document(id="sparse", content="sparse", meta={"kind": "b"}, embedding=EAST,
                 sparse_embedding=_sparse({7: 2.0, 9: 1.0})),
        Document(id="both", content="both", meta={"kind": "b"}, embedding=BETWEEN,
                 sparse_embedding=_sparse({7: 0.5})),
        Document(id="filler-1", content="filler", meta={"kind": "c"}, embedding=NEAR_EAST),
        Document(id="filler-2", content="filler", meta={"kind": "c"}, embedding=NEARER_EAST),
    ]


QUERY_SPARSE = {7: 1.0, 9: 1.0}


@pytest.fixture
def store(make_store):
    store = make_store()
    store.write_documents(_corpus())
    return store


def _ids(documents):
    return [doc.id for doc in documents]


class TestSparseEmbeddingRetrieval:
    def test_ranks_by_the_sparse_inner_product(self, store):
        found = store.sparse_embedding_retrieval(_sparse(QUERY_SPARSE), top_k=5)

        assert _ids(found) == ["sparse", "both"]
        assert [doc.score for doc in found] == [3.0, 0.5]
        assert found[0].content == "sparse" and found[0].meta == {"kind": "b"}

    def test_scale_score_scales_the_inner_product_as_haystack_does(self, store):
        (top, _) = store.sparse_embedding_retrieval(_sparse(QUERY_SPARSE), top_k=5, scale_score=True)

        assert top.score == pytest.approx(1.0 / (1.0 + math.exp(-3.0 / 100)))

    def test_top_k_and_return_embedding(self, store):
        (plain,) = store.sparse_embedding_retrieval(_sparse(QUERY_SPARSE), top_k=1)
        (full,) = store.sparse_embedding_retrieval(_sparse(QUERY_SPARSE), top_k=1, return_embedding=True)

        assert plain.embedding is None
        assert full.embedding == EAST

    def test_a_named_sparse_index_is_read_by_name(self, make_store):
        store = make_store()
        store.write_documents(
            [Document(id="n", content="named", embedding=NORTH)],
            sparse_vectors=[{"bge_m3": {4: 1.0}}],
        )

        found = store.sparse_embedding_retrieval(_sparse({4: 1.0}), sparse_index_name="bge_m3")

        assert _ids(found) == ["n"]

    def test_a_filter_restricts_it_where_the_engine_filters_a_sparse_search(self, store):
        import velesdb

        filters = {"field": "meta.kind", "operator": "==", "value": "b"}
        try:
            store._open_existing_collection().search_request(
                velesdb.SearchOptions(sparse_vector={7: 1.0}, k=1, filter={"condition": {
                    "type": "eq", "field": "kind", "value": "b"}})
            )
        except ValueError as refusal:  # velesdb 8.2.0 filters no sparse-only search
            with pytest.raises(ValueError, match="sparse-only"):
                store.sparse_embedding_retrieval(_sparse({1: 1.0, 7: 1.0}), filters=filters)
            assert "sparse-only" in str(refusal)
            return

        found = store.sparse_embedding_retrieval(_sparse({1: 1.0, 7: 1.0}), filters=filters)

        assert _ids(found) == ["sparse", "both"]

    def test_an_empty_store_finds_nothing_and_a_negative_top_k_is_refused(self, make_store):
        store = make_store()

        assert store.sparse_embedding_retrieval(_sparse({1: 1.0})) == []
        with pytest.raises(ValueError, match="top_k"):
            store.sparse_embedding_retrieval(_sparse({1: 1.0}), top_k=-1)


class TestHybridRetrieval:
    def test_fuses_the_dense_and_the_sparse_ranking(self, store):
        found = store.hybrid_retrieval(NORTH, _sparse(QUERY_SPARSE), top_k=5)

        assert set(_ids(found)) == {"dense", "sparse", "both", "filler-1", "filler-2"}
        assert _ids(found)[0] == "both"
        scores = [doc.score for doc in found]
        assert scores == sorted(scores, reverse=True)

    def test_a_filter_restricts_it(self, store):
        filters = {"field": "meta.kind", "operator": "==", "value": "b"}

        found = store.hybrid_retrieval(NORTH, _sparse(QUERY_SPARSE), top_k=5, filters=filters)

        assert sorted(_ids(found)) == ["both", "sparse"]

    def test_top_k_and_return_embedding(self, store):
        (plain,) = store.hybrid_retrieval(NORTH, _sparse(QUERY_SPARSE), top_k=1)
        (full,) = store.hybrid_retrieval(NORTH, _sparse(QUERY_SPARSE), top_k=1, return_embedding=True)

        assert plain.embedding is None
        assert full.embedding == BETWEEN

    def test_an_empty_store_finds_nothing_and_a_negative_top_k_is_refused(self, make_store):
        store = make_store()

        assert store.hybrid_retrieval(NORTH, _sparse({1: 1.0})) == []
        with pytest.raises(ValueError, match="top_k"):
            store.hybrid_retrieval(NORTH, _sparse({1: 1.0}), top_k=-1)


class TestComponents:
    def test_the_sparse_retriever_runs_in_a_pipeline(self, store):
        from haystack_velesdb import VelesDBSparseEmbeddingRetriever

        pipeline = Pipeline()
        pipeline.add_component("retriever", VelesDBSparseEmbeddingRetriever(document_store=store, top_k=1))

        result = pipeline.run({"retriever": {"query_sparse_embedding": _sparse(QUERY_SPARSE)}})

        assert _ids(result["retriever"]["documents"]) == ["sparse"]

    def test_the_hybrid_retriever_runs_in_a_pipeline(self, store):
        from haystack_velesdb import VelesDBHybridRetriever

        pipeline = Pipeline()
        pipeline.add_component("retriever", VelesDBHybridRetriever(document_store=store, return_embedding=True))

        result = pipeline.run(
            {"retriever": {"query_embedding": NORTH, "query_sparse_embedding": _sparse(QUERY_SPARSE)}}
        )

        documents = result["retriever"]["documents"]
        assert _ids(documents)[0] == "both"
        assert documents[0].embedding == BETWEEN

    def test_run_arguments_override_the_init_ones(self, store):
        from haystack_velesdb import VelesDBHybridRetriever, VelesDBSparseEmbeddingRetriever

        only_a = {"field": "meta.kind", "operator": "==", "value": "a"}
        hybrid = VelesDBHybridRetriever(document_store=store, top_k=1)
        sparse = VelesDBSparseEmbeddingRetriever(document_store=store, top_k=1)

        fused = hybrid.run(query_embedding=NORTH, query_sparse_embedding=_sparse(QUERY_SPARSE),
                           top_k=5, filters=only_a)["documents"]
        ranked = sparse.run(query_sparse_embedding=_sparse(QUERY_SPARSE), top_k=5)["documents"]

        assert _ids(fused) == ["dense"]
        assert _ids(ranked) == ["sparse", "both"]

    @pytest.mark.parametrize("name", ["VelesDBSparseEmbeddingRetriever", "VelesDBHybridRetriever"])
    def test_a_component_round_trips_through_to_dict(self, store, name):
        import haystack_velesdb

        cls = getattr(haystack_velesdb, name)
        retriever = cls(document_store=store, top_k=3, filters={"field": "meta.kind", "operator": "==", "value": "b"},
                        return_embedding=True, sparse_index_name="bge_m3")

        rebuilt = cls.from_dict(retriever.to_dict())

        assert rebuilt.to_dict() == retriever.to_dict()
        assert retriever.to_dict()["init_parameters"]["sparse_index_name"] == "bge_m3"
