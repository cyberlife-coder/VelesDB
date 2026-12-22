"""Every public numeric argument is read by the common validators, by name.

Before (review r3 M2): the graph retriever read ``timeout_ms`` not at all
(``-5`` and ``True`` were kept), and the memories compared ``top_k < 1`` and
``limit < 1`` (``True`` and ``1.5`` passed) and read ``confidence`` and
``min_confidence`` not at all.
"""

from __future__ import annotations

import math

import pytest
from llama_index.core import VectorStoreIndex
from llama_index.core.embeddings import MockEmbedding
from llama_index.core.schema import TextNode
from velesdb_test_support import assert_the_engine_decides

NOT_AN_INTEGER = [True, 2.0, "2"]
NOT_A_COUNT = [0, -1]
NOT_A_FRACTION = [True, math.nan, math.inf, -0.1, 1.5, "0.5"]
DIM = 4
VECTOR = [1.0, 0.0, 0.0, 0.0]


@pytest.fixture
def index(make_store):
    store = make_store()
    store.add([TextNode(id_="a", text="a", embedding=VECTOR)])
    store.client.create_graph_collection("kg")
    return VectorStoreIndex.from_vector_store(store, embed_model=MockEmbedding(embed_dim=DIM))


def _native(index, **kwargs):
    from llamaindex_velesdb import GraphRetriever

    return GraphRetriever(index=index, mode="native", graph_collection_name="kg", **kwargs)


def _rest(index, **kwargs):
    from llamaindex_velesdb import GraphRetriever

    return GraphRetriever(index=index, mode="rest", **kwargs)


def _qa(index, **kwargs):
    from llamaindex_velesdb import GraphQARetriever

    return GraphQARetriever(index=index, mode="native", graph_collection_name="kg", **kwargs)


GRAPH_CASES = [
    (name, build, value)
    for build in (_native, _qa)
    for name in ("seed_k", "expand_k")
    for value in NOT_AN_INTEGER + NOT_A_COUNT
] + [("max_depth", _native, value) for value in NOT_AN_INTEGER + [-1, 2**32]] + [
    ("timeout_ms", _rest, value) for value in NOT_AN_INTEGER + [0, -5, 10**9]
]


@pytest.mark.parametrize("name, build, value", GRAPH_CASES)
def test_a_graph_retriever_refuses_a_number_that_is_not_one(index, name, build, value):
    with pytest.raises((TypeError, ValueError)) as refusal:
        build(index, **{name: value})

    assert name in str(refusal.value)


def test_a_graph_retriever_keeps_numbers_that_are_numbers(index):
    retriever = _rest(index, seed_k=2, expand_k=5, max_depth=0, timeout_ms=2500)

    assert (retriever._seed_k, retriever._expand_k, retriever._max_depth, retriever._timeout_ms) == (2, 5, 0, 2500)


@pytest.fixture
def memories(tmp_path):
    from llamaindex_velesdb.memory import (
        VelesDBChatMemory,
        VelesDBEpisodicMemory,
        VelesDBProceduralMemory,
        VelesDBSemanticMemory,
    )

    path = str(tmp_path / "memory")
    semantic = VelesDBSemanticMemory(db_path=path, dimension=DIM)
    semantic.add_fact(1, "alpha", VECTOR)
    episodic = VelesDBEpisodicMemory(db_path=path, dimension=DIM)
    episodic.record_event("seen", {"x": 1}, VECTOR)
    procedural = VelesDBProceduralMemory(db_path=path, dimension=DIM)
    procedural.learn("alpha", ["one"], embedding=VECTOR)
    chat = VelesDBChatMemory(db_path=path, dimension=DIM)
    return semantic, episodic, procedural, chat


COUNT_CALLS = [
    ("top_k", lambda m, v: m[0].query(VECTOR, top_k=v)),
    ("top_k", lambda m, v: m[1].recall(VECTOR, top_k=v)),
    ("limit", lambda m, v: m[1].recent(limit=v)),
    ("top_k", lambda m, v: m[2].recall(VECTOR, top_k=v)),
    ("limit", lambda m, v: m[3].load_history(limit=v)),
]
FRACTION_CALLS = [
    ("min_confidence", lambda m, v: m[2].recall(VECTOR, min_confidence=v)),
    ("confidence", lambda m, v: m[2].learn("beta", ["two"], embedding=VECTOR, confidence=v)),
]


@pytest.mark.parametrize(
    "name, call, value",
    [(name, call, value) for name, call in COUNT_CALLS for value in NOT_AN_INTEGER + NOT_A_COUNT],
)
def test_a_memory_count_is_a_count(memories, name, call, value):
    with pytest.raises((TypeError, ValueError), match=name):
        call(memories, value)


@pytest.mark.parametrize("name, call", COUNT_CALLS)
def test_a_memory_count_is_not_capped_at_the_search_limit(memories, name, call):
    """Review r4 L2: a count took ``validate_k``'s 10 000 search cap. The
    engine reads it as a ``usize`` and has the last word: it answers up to
    what it holds, or refuses with its own error a count above the
    database's ``search.max_results`` (velesdb after 8.2.0)."""
    assert_the_engine_decides(lambda: call(memories, 20_000))
    assert_the_engine_decides(lambda: call(memories, 2**64 - 1))
    with pytest.raises(ValueError, match=f"{name} must be at most 18446744073709551615"):
        call(memories, 2**64)


@pytest.mark.parametrize(
    "name, call, value",
    [(name, call, value) for name, call in FRACTION_CALLS for value in NOT_A_FRACTION],
)
def test_a_memory_confidence_is_a_fraction(memories, name, call, value):
    with pytest.raises((TypeError, ValueError), match=name):
        call(memories, value)

    assert [found["name"] for found in memories[2].recall(VECTOR, top_k=5)] == ["alpha"]


@pytest.mark.parametrize("value", [True, 2.0, "3", -1, 2**64])
def test_a_fact_id_is_a_u64(memories, value):
    # Before: ``fact_id=True`` was stored as id 1; ``-1`` and ``2**64`` came
    # back as the engine's unnamed ``OverflowError``.
    with pytest.raises((TypeError, ValueError), match="fact_id"):
        memories[0].add_fact(value, "beta", VECTOR)

    assert [found["id"] for found in memories[0].query(VECTOR, top_k=5)] == [1]


@pytest.mark.parametrize("value", [-1, 2**64])
def test_a_procedure_id_is_a_u64(memories, value):
    with pytest.raises(ValueError, match="name_or_id"):
        memories[2].reinforce(value)


def test_memory_numbers_that_are_numbers_still_read(memories):
    semantic, episodic, procedural, chat = memories

    assert len(semantic.query(VECTOR, top_k=1)) == 1
    assert len(episodic.recent(limit=1)) == 1
    assert len(procedural.recall(VECTOR, top_k=1, min_confidence=0.0)) == 1
    assert len(chat.load_history(limit=1)) == 1
