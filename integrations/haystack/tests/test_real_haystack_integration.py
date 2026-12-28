"""End-to-end smoke test against a real ``haystack-ai`` install.

The unit tests in ``test_document_store.py`` use stubs to keep the suite
lightweight. Stubs cannot catch protocol drift between this integration
and the actual Haystack 2.x runtime — e.g., a missing ``@component``
decorator, a renamed pipeline socket, or a filter format change. This
file fills that gap.

``haystack-ai`` is a dependency of the connector, so a missing or broken
install fails this module; it is never skipped. CI also runs every
``test_real_haystack_*.py`` file alone on a minimal install of the
published ``velesdb`` floor.

Each test creates its own ``VelesDBDocumentStore`` against a tmp dir, so
the suite is self-contained and parallelizable.
"""
from __future__ import annotations

import time
from typing import List

import pytest

# The whole file needs the real haystack-ai; the stubbed unit tests in
# ``test_document_store.py`` leave nothing of theirs in ``sys.modules``, so a
# plain import here is the real package whatever was collected first.
from haystack import Pipeline, component  # noqa: E402
from haystack.dataclasses import Document  # noqa: E402
from haystack.document_stores.types import DuplicatePolicy  # noqa: E402
from haystack.utils import expit  # noqa: E402

from haystack_velesdb import VelesDBDocumentStore  # noqa: E402


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _store(tmp_path) -> VelesDBDocumentStore:
    """Build a small-dimension store against a unique tmp directory."""
    return VelesDBDocumentStore(
        path=str(tmp_path / "real_haystack"),
        collection_name="real_test",
        embedding_dim=4,
        metric="cosine",
    )


def _wait_until(predicate, timeout_s: float = 2.0, interval_s: float = 0.02):
    """Poll *predicate* until it returns truthy or *timeout_s* elapses.

    The real streaming ingestion channel flushes asynchronously on its own
    background interval (engine default ~50ms), independent of
    ``DocumentStore.flush()``. Tests that exercise ``stream_insert`` /
    ``write_documents_streaming`` need to wait for that eventual visibility
    instead of asserting immediately after the call returns.
    """
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(interval_s)
    return predicate()


def _docs() -> List[Document]:
    return [
        Document(
            id="doc-en-1",
            content="VelesDB is a local-first vector database.",
            embedding=[1.0, 0.0, 0.0, 0.0],
            meta={"lang": "en", "score": 0.9},
        ),
        Document(
            id="doc-en-2",
            content="Microsecond retrieval latency via HNSW.",
            embedding=[0.9, 0.1, 0.0, 0.0],
            meta={"lang": "en", "score": 0.7},
        ),
        Document(
            id="doc-fr-1",
            content="Base de donnees vectorielle locale.",
            embedding=[0.0, 1.0, 0.0, 0.0],
            meta={"lang": "fr", "score": 0.8},
        ),
    ]


# ---------------------------------------------------------------------------
# Protocol & lifecycle
# ---------------------------------------------------------------------------


def test_protocol_methods_exist() -> None:
    """The class advertises every method Haystack 2.x's DocumentStore expects."""
    for method in (
        "count_documents",
        "filter_documents",
        "write_documents",
        "delete_documents",
        "embedding_retrieval",
        "to_dict",
        "from_dict",
    ):
        assert hasattr(VelesDBDocumentStore, method), f"missing protocol method: {method}"


def test_round_trip_with_real_haystack_documents(tmp_path) -> None:
    """Real haystack.Document objects round-trip through write/read/delete."""
    store = _store(tmp_path)
    written = store.write_documents(_docs())
    assert written == 3
    assert store.count_documents() == 3

    all_docs = store.filter_documents()
    assert {d.id for d in all_docs} == {"doc-en-1", "doc-en-2", "doc-fr-1"}

    store.delete_documents(["doc-fr-1"])
    assert store.count_documents() == 2


def test_haystack_filter_round_trip_via_real_velesdb(tmp_path) -> None:
    """A standard Haystack filter (operator/field/value) reaches a real VelesDB
    collection through the translator and returns matching documents.
    """
    store = _store(tmp_path)
    store.write_documents(_docs())
    en_only = store.filter_documents(
        {"field": "meta.lang", "operator": "==", "value": "en"}
    )
    assert {d.id for d in en_only} == {"doc-en-1", "doc-en-2"}


def test_haystack_filter_logical_and_via_real_velesdb(tmp_path) -> None:
    """A composite Haystack AND filter narrows results correctly."""
    store = _store(tmp_path)
    store.write_documents(_docs())
    high_en = store.filter_documents({
        "operator": "AND",
        "conditions": [
            {"field": "meta.lang", "operator": "==", "value": "en"},
            {"field": "meta.score", "operator": ">", "value": 0.8},
        ],
    })
    assert {d.id for d in high_en} == {"doc-en-1"}


def test_embedding_retrieval_with_filter_via_real_velesdb(tmp_path) -> None:
    """embedding_retrieval respects a Haystack filter against the real backend."""
    store = _store(tmp_path)
    store.write_documents(_docs())
    results = store.embedding_retrieval(
        query_embedding=[1.0, 0.0, 0.0, 0.0],
        top_k=10,
        filters={"field": "meta.lang", "operator": "==", "value": "fr"},
    )
    assert {d.id for d in results} == {"doc-fr-1"}


def test_duplicate_policy_skip_with_real_haystack(tmp_path) -> None:
    """SKIP must leave existing docs alone (regression for v1.14.2 fix)."""
    store = _store(tmp_path)
    store.write_documents([Document(
        id="dup", content="original", embedding=[0.1, 0.2, 0.3, 0.4]
    )])
    written = store.write_documents(
        [Document(id="dup", content="REPLACED", embedding=[0.5, 0.5, 0.5, 0.5])],
        policy=DuplicatePolicy.SKIP,
    )
    assert written == 0
    assert store.filter_documents()[0].content == "original"


# ---------------------------------------------------------------------------
# Streaming ingestion — real velesdb Collection.stream_insert (issue #1548)
#
# The real binding requires streaming to be enabled before ``stream_insert``
# will accept points (it raises "streaming is not configured on this
# collection" otherwise): the store's ``enable_streaming()``, as in the
# LangChain and LlamaIndex stores.
# ---------------------------------------------------------------------------


def test_stream_insert_round_trips_via_real_velesdb(tmp_path) -> None:
    """The real streaming channel is async (bounded queue, own background
    flush interval, default ~50ms) — poll for eventual visibility instead of
    asserting immediately after ``stream_insert`` returns."""
    store = _store(tmp_path)
    store.enable_streaming()

    count = store.stream_insert(_docs())
    assert count == 3

    assert _wait_until(lambda: store.count_documents() == 3)
    assert {d.id for d in store.filter_documents()} == {
        "doc-en-1", "doc-en-2", "doc-fr-1",
    }


def test_write_documents_streaming_round_trips_via_real_velesdb(tmp_path) -> None:
    store = _store(tmp_path)
    store.enable_streaming()

    written = store.write_documents_streaming(_docs(), batch_size=2)
    assert written == 3

    assert _wait_until(lambda: store.count_documents() == 3)
    # count() and vector-searchability can land at slightly different times
    # (HNSW indexing trails the raw point store) — poll the search itself.
    results_holder: dict = {}

    def _search_ready() -> bool:
        found = store.embedding_retrieval(
            query_embedding=[1.0, 0.0, 0.0, 0.0], top_k=1
        )
        if found:
            results_holder["docs"] = found
        return bool(found)

    assert _wait_until(_search_ready)
    assert results_holder["docs"][0].id == "doc-en-1"


# ---------------------------------------------------------------------------
# CollectionAdminMixin — real velesdb Database.train_pq / analyze_collection
# (issue #1548)
# ---------------------------------------------------------------------------


def test_analyze_and_get_collection_stats_via_real_velesdb(tmp_path) -> None:
    store = _store(tmp_path)
    store.write_documents(_docs())

    stats = store.analyze_collection()
    assert stats["total_points"] == 3

    cached = store.get_collection_stats()
    assert cached is not None
    assert cached["total_points"] == 3


def test_is_metadata_only_false_for_vector_collection_via_real_velesdb(tmp_path) -> None:
    store = _store(tmp_path)
    store.write_documents(_docs())
    assert store.is_metadata_only() is False


@pytest.mark.parametrize("embedding", [None, []])
@pytest.mark.parametrize("write", ["write_documents", "stream_insert", "write_documents_streaming"])
def test_a_document_without_an_embedding_is_refused_up_front_via_real_velesdb(
    tmp_path, embedding, write
) -> None:
    """Every row of a vector collection stores a vector: a document without
    an embedding is refused before anything is written, the error naming
    it — never logged as "stored" while core refuses the whole batch."""
    store = _store(tmp_path)
    docs = _docs() + [Document(id="no-vector", content="text only", embedding=embedding)]

    with pytest.raises(ValueError, match="no-vector"):
        getattr(store, write)(docs)

    assert store.count_documents() == 0


def test_a_metadata_only_collection_takes_documents_without_an_embedding(tmp_path) -> None:
    store = _store(tmp_path)
    store._get_db().create_metadata_collection("real_test")

    written = store.write_documents([Document(id="m-1", content="text only")])

    assert written == 1
    assert store.is_metadata_only() is True
    assert [d.id for d in store.filter_documents()] == ["m-1"]


# ---------------------------------------------------------------------------
# Pipeline integration — exercises the @component decorator contract
# ---------------------------------------------------------------------------


@component
class VelesRetriever:
    """A hand-rolled ``@component`` wrapper around ``embedding_retrieval``.

    The README and ``examples/rag_pipeline.py`` now use the shipped
    ``VelesDBEmbeddingRetriever`` instead (see
    ``test_shipped_embedding_retriever_component_runs`` below); this class
    stays only to exercise the generic Haystack 2.x ``@component`` contract
    for callers who need custom retrieval logic beyond what the shipped
    component offers. The decorator is REQUIRED — without it,
    ``Pipeline.add_component`` raises.
    """

    def __init__(self, document_store: VelesDBDocumentStore, top_k: int = 5) -> None:
        self._store = document_store
        self._top_k = top_k

    @component.output_types(documents=List[Document])
    def run(self, query_embedding: List[float]) -> dict:
        return {
            "documents": self._store.embedding_retrieval(
                query_embedding, top_k=self._top_k
            )
        }


def test_pipeline_with_decorated_retriever(tmp_path) -> None:
    """A real Haystack Pipeline accepts a custom decorated component and runs.

    Without the @component decorator, ``add_component`` raises
    ``PipelineError`` — this test would fail at construction.
    """
    store = _store(tmp_path)
    store.write_documents(_docs())

    pipeline = Pipeline()
    pipeline.add_component("retriever", VelesRetriever(store, top_k=2))

    result = pipeline.run({"retriever": {"query_embedding": [1.0, 0.0, 0.0, 0.0]}})
    docs = result["retriever"]["documents"]
    assert len(docs) == 2
    # Top result should be the closest English doc to the query vector.
    assert docs[0].id == "doc-en-1"


def test_shipped_embedding_retriever_component_runs(tmp_path) -> None:
    """The package now ships VelesDBEmbeddingRetriever, so callers no longer
    hand-roll a @component wrapper. It runs standalone and inside a Pipeline."""
    from haystack_velesdb import VelesDBEmbeddingRetriever

    store = _store(tmp_path)
    store.write_documents(_docs())
    retriever = VelesDBEmbeddingRetriever(document_store=store, top_k=2)

    out = retriever.run(query_embedding=[1.0, 0.0, 0.0, 0.0])
    assert [d.id for d in out["documents"]][0] == "doc-en-1"

    pipeline = Pipeline()
    pipeline.add_component("retriever", retriever)
    result = pipeline.run({"retriever": {"query_embedding": [1.0, 0.0, 0.0, 0.0]}})
    assert len(result["retriever"]["documents"]) == 2


def test_shipped_embedding_retriever_serialization_roundtrip(tmp_path) -> None:
    """to_dict/from_dict rebuilds the component and its store for pipeline YAML."""
    from haystack_velesdb import VelesDBEmbeddingRetriever

    retriever = VelesDBEmbeddingRetriever(
        document_store=_store(tmp_path), top_k=3, scale_score=False
    )
    restored = VelesDBEmbeddingRetriever.from_dict(retriever.to_dict())
    assert restored._top_k == 3
    assert restored._scale_score is False
    assert isinstance(restored._document_store, VelesDBDocumentStore)


def test_filter_documents_pages_within_a_ceiling_below_the_default_page(tmp_path) -> None:
    """``filter_documents`` scrolls without naming a page size, so a database
    whose ``search.max_results`` is below the default page of 100 still
    returns every document: a default is not a request."""
    import velesdb

    store = _store(tmp_path)
    config = velesdb.VelesConfigOptions(search=velesdb.SearchConfigOptions(max_results=50))
    store._db = velesdb.Database(str(tmp_path / "real_haystack"), config=config)
    docs = [
        Document(id=f"doc-{i}", content=f"row {i}", embedding=[1.0, float(i), 0.5, 0.25], meta={"n": i})
        for i in range(120)
    ]
    store.write_documents(docs)
    assert len(store.filter_documents()) == 120


# ---------------------------------------------------------------------------
# scale_score: 0 to 1, higher is closer, under every metric
# ---------------------------------------------------------------------------

_DENSE = {"near": [3.0, 0.0, 0.0, 0.0], "side": [0.0, 3.0, 0.0, 0.0], "far": [-3.0, 0.0, 0.0, 0.0]}
_BINARY = {"near": [1.0, 1.0, 0.0, 0.0], "side": [1.0, 0.0, 1.0, 0.0], "far": [0.0, 0.0, 1.0, 1.0]}
_SCALED = {
    "cosine": (_DENSE, [1.0, 0.5, 0.0]),
    "euclidean": (_DENSE, [1.0, 1 / (1 + 18 ** 0.5), 1 / (1 + 6.0)]),
    "dot": (_DENSE, [expit(9.0 / 100), expit(0.0), expit(-9.0 / 100)]),
    "hamming": (_BINARY, [1.0, 1 / 3, 1 / 5]),
    "jaccard": (_BINARY, [1.0, 1 / 3, 0.0]),
}


@pytest.mark.parametrize("metric", sorted(_SCALED))
def test_scale_score_is_between_0_and_1_and_higher_is_closer(tmp_path, metric) -> None:
    """What ``scale_score=True`` means in Haystack: "a range of 0 to 1, where
    1 means extremely relevant". A raw inner product is neither bounded nor
    comparable with the other metrics' scores, so it is scaled the way
    Haystack's own stores scale it."""
    vectors, expected = _SCALED[metric]
    store = VelesDBDocumentStore(
        path=str(tmp_path / "db"), collection_name="scaled", embedding_dim=4, metric=metric
    )
    store.write_documents(
        [Document(id=name, content=name, embedding=vector) for name, vector in vectors.items()]
    )
    store.flush()

    scaled = store.embedding_retrieval(vectors["near"], top_k=3, scale_score=True)

    assert [doc.id for doc in scaled] == ["near", "side", "far"]
    assert [doc.score for doc in scaled] == pytest.approx(expected, abs=1e-6)
    assert all(0.0 <= doc.score <= 1.0 for doc in scaled)


def test_the_dot_product_scaling_factor_is_haystacks_own() -> None:
    from haystack.document_stores.in_memory import document_store as in_memory

    from haystack_velesdb import document_store as ours

    assert ours.DOT_PRODUCT_SCALING_FACTOR == in_memory.DOT_PRODUCT_SCALING_FACTOR
