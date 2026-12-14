"""Two stores on one path in one process share one database handle.

Before: each store and memory opened its own ``velesdb.Database``; the
engine admits one per directory, so a second store on the path — one per
collection, or a memory beside the store — failed with ``[VELES-031]``.
"""

from __future__ import annotations

import pytest

from .conftest import HashEmbeddings


def test_a_store_per_collection_on_one_path(make_store):
    docs, notes = make_store("docs"), make_store("notes")

    docs.add_texts(["alpha"], ids=["a"])
    notes.add_texts(["beta"], ids=["b"])

    assert [doc.id for doc in docs.get_by_ids(["a", "b"])] == ["a"]
    assert [doc.id for doc in notes.get_by_ids(["a", "b"])] == ["b"]
    assert notes._get_db() is docs._get_db()


def test_a_memory_beside_a_store_on_the_same_path(make_store, tmp_path):
    pytest.importorskip("langchain", reason="the memory classes need the classic langchain package")
    from langchain_velesdb import VelesDBSemanticMemory

    store = make_store()
    store.add_texts(["alpha"], ids=["a"])

    memory = VelesDBSemanticMemory(path=str(tmp_path / "db"), embedding=HashEmbeddings())
    memory.add_fact("the sky is blue")

    assert [doc.id for doc in store.get_by_ids(["a"])] == ["a"]
    assert [fact["content"] for fact in memory.query("the sky is blue", k=1)] == ["the sky is blue"]
