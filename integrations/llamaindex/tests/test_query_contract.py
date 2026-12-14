"""Every field of a ``VectorStoreQuery`` is used, or the query is refused.

Before: ``query()`` read the embedding, the top-k and the filters and nothing
else. ``mode`` was ignored (a ``TEXT_SEARCH`` or ``HYBRID`` query ran as a
dense one), ``node_ids`` / ``doc_ids`` did not restrict anything,
``similarity_top_k=0`` became 10, a query without an embedding returned
nothing, ``batch_query`` dropped each query's filters, a score threshold of
0.0 was not applied, and ``query_ids`` returned point ids that ``get_nodes``
does not take.
"""

from __future__ import annotations

import pytest
from llama_index.core import StorageContext, VectorStoreIndex
from llama_index.core.embeddings.mock_embed_model import MockEmbedding
from llama_index.core.schema import NodeRelationship, RelatedNodeInfo
from llama_index.core.vector_stores.types import (
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
    VectorStoreQueryMode,
)

from conftest import DIMENSION, embed, text_node

TEXTS = {
    "n1": "the quick brown fox",
    "n2": "a lazy dog sleeps",
    "n3": "the fox and the dog",
    "n4": "vector databases store embeddings",
}
DOC_OF = {"n1": "doc-a", "n2": "doc-a", "n3": "doc-b", "n4": "doc-b"}
GROUP_OF = {"n1": "x", "n2": "y", "n3": "x", "n4": "y"}
GROUP_X = MetadataFilters(
    filters=[MetadataFilter(key="group", operator=FilterOperator.EQ, value="x")]
)


def _node(key: str):
    node = text_node(key, TEXTS[key], group=GROUP_OF[key])
    node.relationships[NodeRelationship.SOURCE] = RelatedNodeInfo(node_id=DOC_OF[key])
    return node


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([_node(key) for key in TEXTS])
    return built


def _query(**fields):
    fields.setdefault("query_embedding", embed(TEXTS["n1"]))
    fields.setdefault("similarity_top_k", len(TEXTS))
    return VectorStoreQuery(**fields)


def _ids(result):
    return sorted(result.ids)


# ---------------------------------------------------------------------------
# node_ids / doc_ids
# ---------------------------------------------------------------------------


def test_node_ids_restrict_nothing(store):
    """``as_retriever()`` fills them with a partial list (test_index_node_ids)."""
    assert _ids(store.query(_query(node_ids=["n2", "n4"]))) == sorted(TEXTS)


def test_doc_ids_restrict_the_query(store):
    assert _ids(store.query(_query(doc_ids=["doc-b"]))) == ["n3", "n4"]


def test_doc_ids_and_filters_apply_together(store):
    result = store.query(_query(node_ids=["n1", "n4"], doc_ids=["doc-b"], filters=GROUP_X))

    assert _ids(result) == ["n3"]


@pytest.mark.parametrize("field", ["node_ids", "doc_ids"])
def test_an_empty_list_restricts_nothing(store, field):
    assert _ids(store.query(_query(**{field: []}))) == sorted(TEXTS)


def test_a_restricted_query_keeps_its_sparse_vector(make_store):
    built = make_store()
    built.add([_node(key) for key in TEXTS], sparse_vectors=[{4: 1.0}] * len(TEXTS))

    result = built.query(_query(doc_ids=["doc-b"]), sparse_vector={4: 1.0})

    assert _ids(result) == ["n3", "n4"]


# ---------------------------------------------------------------------------
# mode
# ---------------------------------------------------------------------------


def test_text_search_mode_runs_a_text_search(store):
    result = store.query(
        _query(query_embedding=None, query_str="fox", mode=VectorStoreQueryMode.TEXT_SEARCH)
    )

    assert _ids(result) == ["n1", "n3"]
    assert result.ids == store.text_query("fox", similarity_top_k=len(TEXTS)).ids


def test_hybrid_mode_runs_a_hybrid_search(store):
    query = _query(query_str="fox", mode=VectorStoreQueryMode.HYBRID, alpha=0.3)

    result = store.query(query)

    expected = store.hybrid_query(
        "fox", query.query_embedding, similarity_top_k=len(TEXTS), vector_weight=0.3
    )
    assert (result.ids, result.similarities) == (expected.ids, expected.similarities)


def test_hybrid_top_k_is_the_number_of_hybrid_results(store):
    query = _query(
        query_str="fox", mode=VectorStoreQueryMode.HYBRID, similarity_top_k=4, hybrid_top_k=1
    )

    assert len(store.query(query).ids) == 1


@pytest.mark.parametrize(
    "mode", [VectorStoreQueryMode.TEXT_SEARCH, VectorStoreQueryMode.HYBRID]
)
def test_the_text_modes_keep_filters_and_ids(store, mode):
    result = store.query(_query(query_str="fox", mode=mode, filters=GROUP_X, doc_ids=["doc-b"]))

    assert _ids(result) == ["n3"]


@pytest.mark.parametrize(
    "mode", [VectorStoreQueryMode.TEXT_SEARCH, VectorStoreQueryMode.HYBRID]
)
def test_the_text_modes_need_a_query_string(store, mode):
    with pytest.raises(ValueError, match="query_str"):
        store.query(_query(mode=mode))


@pytest.mark.parametrize(
    "mode",
    [
        VectorStoreQueryMode.SPARSE,
        VectorStoreQueryMode.MMR,
        VectorStoreQueryMode.SEMANTIC_HYBRID,
        VectorStoreQueryMode.SVM,
    ],
)
def test_a_mode_the_store_does_not_run_is_refused_by_name(store, mode):
    with pytest.raises(ValueError) as refusal:
        store.query(_query(query_str="fox", mode=mode))

    assert repr(mode.value) in str(refusal.value)
    assert "'default', 'hybrid', 'text_search'" in str(refusal.value)


# ---------------------------------------------------------------------------
# fields that are read in one mode only, or never
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "fields, name",
    [
        ({"alpha": 0.5}, "alpha"),
        ({"hybrid_top_k": 2}, "hybrid_top_k"),
        ({"sparse_top_k": 2}, "sparse_top_k"),
        ({"mmr_threshold": 0.5}, "mmr_threshold"),
        ({"output_fields": ["text"]}, "output_fields"),
        ({"embedding_field": "vec"}, "embedding_field"),
    ],
)
def test_a_field_the_default_mode_does_not_read_is_refused(store, fields, name):
    with pytest.raises(ValueError, match=name):
        store.query(_query(**fields))


def test_sparse_top_k_is_refused_in_hybrid_mode_too(store):
    with pytest.raises(ValueError, match="sparse_top_k"):
        store.query(_query(query_str="fox", mode=VectorStoreQueryMode.HYBRID, sparse_top_k=2))


def test_a_default_query_without_an_embedding_is_refused(store):
    with pytest.raises(ValueError, match="query_embedding"):
        store.query(VectorStoreQuery(query_str="fox", similarity_top_k=2))


@pytest.mark.parametrize("top_k", [0, -1])
def test_a_top_k_below_one_is_refused(store, top_k):
    with pytest.raises(ValueError):
        store.query(_query(similarity_top_k=top_k))


@pytest.mark.parametrize(
    "mode", [VectorStoreQueryMode.TEXT_SEARCH, VectorStoreQueryMode.HYBRID]
)
@pytest.mark.parametrize(
    "option", [{"sparse_vector": {4: 1.0}}, {"search_quality": "fast"}]
)
def test_an_option_of_the_dense_search_is_refused_in_a_text_mode(store, mode, option):
    with pytest.raises(TypeError, match="unexpected keyword argument"):
        store.query(_query(query_str="fox", mode=mode), **option)


def test_the_refusal_in_a_text_mode_names_the_method_and_the_mode(store):
    """It read ``query in mode 'text_search'() got ...``: the mode sat inside the call."""
    expected = (
        "query() in mode 'text_search' got an unexpected keyword argument 'search_quality'"
    )

    with pytest.raises(TypeError) as refusal:
        store.query(
            _query(query_str="fox", mode=VectorStoreQueryMode.TEXT_SEARCH), search_quality="fast"
        )

    assert str(refusal.value) == expected


def test_the_stores_default_quality_does_not_stop_a_text_query(make_store):
    built = make_store(search_quality="accurate")
    built.add([_node(key) for key in TEXTS])

    result = built.query(
        _query(query_embedding=None, query_str="fox", mode=VectorStoreQueryMode.TEXT_SEARCH)
    )

    assert _ids(result) == ["n1", "n3"]


# ---------------------------------------------------------------------------
# batch_query
# ---------------------------------------------------------------------------


def test_each_query_of_a_batch_keeps_its_own_filters_ids_and_top_k(store):
    results = store.batch_query(
        [
            _query(filters=GROUP_X),
            _query(doc_ids=["doc-b"]),
            _query(doc_ids=["doc-a"], similarity_top_k=1),
            _query(),
        ]
    )

    assert [_ids(result) for result in results[:2]] == [["n1", "n3"], ["n3", "n4"]]
    assert results[2].ids == ["n1"]
    assert _ids(results[3]) == sorted(TEXTS)


def test_a_batch_runs_dense_queries_only(store):
    with pytest.raises(ValueError, match="'text_search'"):
        store.batch_query([_query(query_str="fox", mode=VectorStoreQueryMode.TEXT_SEARCH)])


# ---------------------------------------------------------------------------
# score threshold
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("metric", ["cosine", "euclidean", "dot"])
def test_a_threshold_keeps_the_results_at_or_above_it(make_store, metric):
    built = make_store(metric=metric)
    built.add([_node(key) for key in TEXTS])
    scores = built.query(_query()).similarities
    cut = sorted(scores)[2]

    kept = built.query_with_score_threshold(_query(), score_threshold=cut)

    assert kept.similarities == [score for score in scores if score >= cut]
    assert 0 < len(kept.similarities) < len(scores)


def test_a_threshold_of_zero_is_applied(make_store):
    built = make_store(metric="dot")
    built.add([text_node("up", "up"), text_node("down", "down")])
    built._collection.upsert(
        [{"id": 7, "vector": [-1.0] * DIMENSION, "payload": {"text": "neg", "node_id": "neg"}}]
    )
    query = VectorStoreQuery(query_embedding=[1.0] * DIMENSION, similarity_top_k=3)

    assert "neg" in built.query(query).ids
    assert "neg" not in built.query_with_score_threshold(query, score_threshold=0.0).ids
    assert "neg" in built.query_with_score_threshold(query, score_threshold=-100.0).ids


@pytest.mark.parametrize("threshold", [True, "0.5", None, float("nan")])
def test_a_threshold_that_is_not_a_finite_number_is_refused(store, threshold):
    with pytest.raises((TypeError, ValueError), match="score_threshold"):
        store.query_with_score_threshold(_query(), score_threshold=threshold)


# ---------------------------------------------------------------------------
# query_ids / get_nodes
# ---------------------------------------------------------------------------


def test_query_ids_returns_the_node_ids_get_nodes_takes(store):
    ids = store.query_ids(embed(TEXTS["n1"]), top_k=2)

    assert ids == store.query(_query(similarity_top_k=2)).ids
    assert [node.node_id for node in store.get_nodes(ids)] == ids


def test_get_nodes_takes_filters(store):
    assert sorted(n.node_id for n in store.get_nodes(filters=GROUP_X)) == ["n1", "n3"]


def test_get_nodes_takes_node_ids_and_filters_together(store):
    found = store.get_nodes(node_ids=["n1", "n2"], filters=GROUP_X)

    assert [node.node_id for node in found] == ["n1"]


def test_get_nodes_needs_node_ids_or_filters(store):
    with pytest.raises(ValueError, match="node_ids or filters"):
        store.get_nodes()


# ---------------------------------------------------------------------------
# through LlamaIndex's own retriever
# ---------------------------------------------------------------------------


@pytest.fixture
def index(store):
    return VectorStoreIndex.from_vector_store(
        store, embed_model=MockEmbedding(embed_dim=DIMENSION)
    )


def _retrieved(index, **retriever_kwargs):
    retriever_kwargs.setdefault("similarity_top_k", len(TEXTS))
    return sorted(
        hit.node.node_id for hit in index.as_retriever(**retriever_kwargs).retrieve("fox")
    )


def test_the_default_retriever_runs(index):
    assert _retrieved(index) == sorted(TEXTS)


def test_the_retriever_passes_filters_and_doc_ids(index):
    assert _retrieved(index, filters=GROUP_X) == ["n1", "n3"]
    assert _retrieved(index, doc_ids=["doc-a"]) == ["n1", "n2"]


def test_a_retriever_built_with_node_ids_is_not_restricted_to_them(index):
    """The ids a retriever holds are ``nodes_dict``'s, partial for this store."""
    from llama_index.core.indices.vector_store.retrievers import VectorIndexRetriever

    retriever = VectorIndexRetriever(index, node_ids=["n4"], similarity_top_k=len(TEXTS))

    assert sorted(hit.node.node_id for hit in retriever.retrieve("fox")) == sorted(TEXTS)


def test_the_retriever_runs_the_text_modes(index):
    assert _retrieved(index, vector_store_query_mode="text_search") == ["n1", "n3"]
    assert len(_retrieved(index, vector_store_query_mode="hybrid", alpha=0.5)) == len(TEXTS)


def test_the_retriever_passes_vector_store_kwargs(index):
    assert _retrieved(index, vector_store_kwargs={"search_quality": "accurate"}) == sorted(TEXTS)
    with pytest.raises(TypeError, match="'serach_quality'"):
        _retrieved(index, vector_store_kwargs={"serach_quality": "accurate"})


def test_an_index_built_through_the_store_is_queried_through_it(make_store):
    from llama_index.core import Document

    built = make_store("built")
    index = VectorStoreIndex.from_documents(
        [Document(text="the quick brown fox", id_="doc-1")],
        storage_context=StorageContext.from_defaults(vector_store=built),
        embed_model=MockEmbedding(embed_dim=DIMENSION),
    )

    hits = index.as_retriever(doc_ids=["doc-1"]).retrieve("fox")

    assert [hit.node.ref_doc_id for hit in hits] == ["doc-1"]
