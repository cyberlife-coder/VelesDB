"""The memories read every numeric argument with the common validators, by name.

Before (review r3 M2): the memories compared ``top_k < 1`` (``True`` and
``1.5`` passed), and read ``k``, ``window``, ``confidence`` and
``min_confidence`` not at all. The memory classes need the full
``langchain`` package; the graph retrievers' arguments are pinned in
``test_numeric_arguments_everywhere.py``.
"""

from __future__ import annotations

import math

import pytest
from velesdb_test_support import assert_the_engine_decides, require_extra

require_extra("langchain", "dev")

from .conftest import DIMENSION, HashEmbeddings  # noqa: E402

NOT_AN_INTEGER = [True, 2.0, "2"]
NOT_A_COUNT = [0, -1]
NOT_A_FRACTION = [True, math.nan, math.inf, -0.1, 1.5, "0.5"]
NOT_AN_ID = [True, 2.0, -1, 2**64]


def _chat(path, **kwargs):
    from langchain_velesdb import VelesDBChatMemory

    return VelesDBChatMemory(path=path, dimension=DIMENSION, **kwargs)


def _semantic(path):
    from langchain_velesdb import VelesDBSemanticMemory

    memory = VelesDBSemanticMemory(path=path, embedding=HashEmbeddings(), dimension=DIMENSION)
    memory.add_fact("alpha")
    return memory


def _procedural(path):
    from langchain_velesdb import VelesDBProceduralMemory

    memory = VelesDBProceduralMemory(path=path, dimension=DIMENSION, embeddings=HashEmbeddings())
    memory.learn("alpha", ["one"])
    return memory



@pytest.mark.parametrize("value", NOT_AN_INTEGER + NOT_A_COUNT)
def test_the_chat_memory_window_is_a_count(tmp_path, value):
    with pytest.raises((TypeError, ValueError), match="window"):
        _chat(str(tmp_path / "db"), window=value)


@pytest.mark.parametrize("value", NOT_AN_INTEGER + NOT_A_COUNT)
def test_the_semantic_memory_k_is_a_count(tmp_path, value):
    memory = _semantic(str(tmp_path / "db"))

    with pytest.raises((TypeError, ValueError), match=r"\bk\b"):
        memory.query("alpha", k=value)


@pytest.mark.parametrize("value", NOT_AN_INTEGER + NOT_A_COUNT)
def test_the_procedural_memory_top_k_is_a_count(tmp_path, value):
    memory = _procedural(str(tmp_path / "db"))

    with pytest.raises((TypeError, ValueError), match="top_k"):
        memory.recall("alpha", top_k=value)


@pytest.mark.parametrize("value", NOT_A_FRACTION)
def test_the_procedural_memory_min_confidence_is_a_fraction(tmp_path, value):
    memory = _procedural(str(tmp_path / "db"))

    with pytest.raises((TypeError, ValueError), match="min_confidence"):
        memory.recall("alpha", min_confidence=value)


@pytest.mark.parametrize("value", NOT_A_FRACTION)
def test_a_learned_confidence_is_a_fraction(tmp_path, value):
    memory = _procedural(str(tmp_path / "db"))

    with pytest.raises((TypeError, ValueError), match="confidence"):
        memory.learn("beta", ["two"], confidence=value)

    assert [found["name"] for found in memory.recall("beta", top_k=5)] == ["alpha"]


@pytest.mark.parametrize("value", NOT_AN_ID + ["3"])
def test_a_fact_id_is_a_u64(tmp_path, value):
    # Before: ``fact_id=True`` was stored as id 1; ``-1`` and ``2**64`` came
    # back as the engine's unnamed ``OverflowError``.
    memory = _semantic(str(tmp_path / "db"))

    with pytest.raises((TypeError, ValueError), match="fact_id"):
        memory.add_fact("beta", fact_id=value)

    assert [found["content"] for found in memory.query("beta", k=5)] == ["alpha"]


@pytest.mark.parametrize("value", NOT_AN_ID[2:])
def test_a_procedure_id_is_a_u64(tmp_path, value):
    memory = _procedural(str(tmp_path / "db"))

    with pytest.raises(ValueError, match="name_or_id"):
        memory.reinforce(value)


def test_numbers_that_are_numbers_still_read(tmp_path):
    path = str(tmp_path / "db")
    assert _chat(path, window=3).window == 3
    assert len(_semantic(path).query("alpha", k=1)) == 1
    assert len(_procedural(path).recall("alpha", top_k=1, min_confidence=0.0)) == 1


def test_a_memory_count_is_not_capped_at_the_search_limit(tmp_path):
    """Review r4 L2: ``k`` and ``window`` took ``validate_k``'s 10 000 cap,
    a cap of the integration's own. The engine reads a ``usize`` and has the
    last word: it answers, or refuses with its own error a count above the
    database's ``search.max_results`` (velesdb after 8.2.0)."""
    path = str(tmp_path / "db")
    memory = _semantic(path)
    procedural = _procedural(str(tmp_path / "other"))

    assert_the_engine_decides(lambda: memory.query("alpha", k=20_000))
    assert_the_engine_decides(lambda: procedural.recall("alpha", top_k=2**64 - 1))
    chat = _chat(path, window=20_000)
    assert chat.window == 20_000
    with pytest.raises(ValueError, match=r"window must be at most 18446744073709551615"):
        _chat(path, window=2**64)
