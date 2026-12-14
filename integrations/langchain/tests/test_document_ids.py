"""A document comes back with the id it was written under, in ``Document.id``.

Before: the store kept only the point id. A returned ``Document`` had no
``id``; the point id was pushed into its metadata as ``_int_id`` instead —
so ``Document.id`` did not round-trip, a document read from the store could
not be told from another by anything LangChain reads, and writing it back
stored ``_int_id`` as if it were the caller's metadata.
"""

from __future__ import annotations

import pytest
from langchain_core.documents import Document

from velesdb_common.ids import point_id

from .conftest import HashEmbeddings

READS = {
    "similarity_search": lambda s: s.similarity_search("alpha", k=1),
    "similarity_search_with_score": lambda s: [d for d, _ in s.similarity_search_with_score("alpha", k=1)],
    "similarity_search_by_vector": lambda s: s.similarity_search_by_vector(
        HashEmbeddings().embed_query("alpha"), k=1
    ),
    "max_marginal_relevance_search": lambda s: s.max_marginal_relevance_search("alpha", k=1),
    "batch_search": lambda s: s.batch_search(["alpha"], k=1)[0],
    "multi_query_search": lambda s: s.multi_query_search(["alpha"], k=1),
    "text_search": lambda s: [d for d, _ in s.text_search("alpha", k=1)],
    "get_by_ids": lambda s: s.get_by_ids(["doc-a"]),
    "scroll": lambda s: [d for d in s.scroll()[0] if d.page_content == "alpha"],
    "query": lambda s: [d for d in s.query("SELECT * FROM docs LIMIT 10") if d.page_content == "alpha"],
    "contains_text_search": lambda s: s.contains_text_search("docs", "text", "alph"),
}


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(
        ["alpha", "beta"], metadatas=[{"lang": "en"}, {"lang": "fr"}], ids=["doc-a", "42"]
    )
    return built


@pytest.mark.parametrize("name", sorted(READS))
def test_a_document_read_from_the_store_carries_its_id_and_only_its_metadata(store, name):
    (document,) = READS[name](store)

    assert document.id == "doc-a"
    assert document.metadata == {"lang": "en"}


def test_a_generated_id_is_the_document_s_id(make_store):
    store = make_store()
    (generated,) = store.add_texts(["alpha"])

    assert store.similarity_search("alpha", k=1)[0].id == generated
    assert store.get_by_ids([generated])[0].id == generated


def test_a_document_read_from_the_store_can_be_written_back(store):
    (document,) = store.get_by_ids(["doc-a"])
    document.metadata["reviewed"] = True

    assert store.add_documents([document]) == ["doc-a"]
    assert store.add_documents([document], ids=["copy"]) == ["copy"]

    assert store.get_collection_info()["point_count"] == 3
    assert [d.metadata for d in store.get_by_ids(["doc-a", "copy"])] == [
        {"lang": "en", "reviewed": True},
        {"lang": "en", "reviewed": True},
    ]


def test_the_id_field_is_the_store_s_own(make_store):
    with pytest.raises(ValueError, match="Metadata key '_doc_id' is a payload field"):
        make_store().add_texts(["alpha"], metadatas=[{"_doc_id": "mine"}])


@pytest.fixture
def legacy(make_store):
    """A store holding two points written before the id was stored."""
    store = make_store()
    store.add_texts(["new"], ids=["new"])
    vector = HashEmbeddings().embed_query
    store._get_db().get_collection("docs").upsert([
        {"id": point_id("old-doc"), "vector": vector("old text"), "payload": {"text": "old text"}},
        {"id": 7, "vector": vector("seven"), "payload": {"text": "seven", "lang": "en"}},
    ])
    return store


def test_get_by_ids_returns_a_point_without_a_stored_id_under_the_id_asked_for(legacy):
    found = legacy.get_by_ids(["old-doc", "7", "absent"])

    assert [(d.id, d.page_content) for d in found] == [("old-doc", "old text"), ("7", "seven")]


def test_a_search_returns_a_point_without_a_stored_id_under_its_decimal_point_id(legacy):
    (document,) = legacy.similarity_search("old text", k=1)

    assert document.id == str(point_id("old-doc"))
    assert legacy.get_by_ids([document.id])[0].page_content == "old text"
    assert legacy.delete([document.id]) is True
    assert legacy.get_by_ids(["old-doc"]) == []


def test_the_graph_retriever_expands_from_the_document_id(make_store):
    from langchain_velesdb import GraphRetriever

    store = make_store()
    store.add_texts(["alpha", "beta"], ids=["a", "b"])
    db = store._get_db()
    db.create_graph_collection("kg")
    graph = db.get_graph_collection("kg")
    for name in ("a", "b"):
        graph.upsert_node_payload(point_id(name), {})
    graph.add_edge({"id": 1, "source": point_id("a"), "target": point_id("b"), "label": "NEXT"})

    docs = GraphRetriever(
        vector_store=store, mode="native", graph_collection_name="kg", seed_k=1
    ).invoke("alpha")

    assert [(d.id, d.metadata["graph_depth"]) for d in docs] == [("a", 0), ("b", 1)]
    assert all("_int_id" not in d.metadata for d in docs)
