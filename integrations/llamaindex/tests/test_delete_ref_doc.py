"""``delete(ref_doc_id)`` deletes the nodes of that document, and no other.

Before: it deleted every node whose ``ref_doc_id`` matched, and then the
point the document id itself names, whatever that node was: a chunk of
another document whose node id happened to be the deleted document's id
went with it, and so did a node with no source document. The LlamaIndex
contract, as ``SimpleVectorStore`` keeps it, is the nodes whose
``ref_doc_id`` is the one given: a node without a source document belongs
to no document, and ``delete_nodes([node_id])`` removes it.
"""

from __future__ import annotations

from llama_index.core.schema import NodeRelationship, RelatedNodeInfo

from conftest import text_node


def _chunk(node_id, document_id):
    node = text_node(node_id)
    node.relationships[NodeRelationship.SOURCE] = RelatedNodeInfo(node_id=document_id)
    return node


def _stored(store):
    nodes, _ = store.scroll()
    return sorted(node.node_id for node in nodes)


def test_a_node_of_another_document_named_like_the_document_stays(make_store):
    store = make_store()
    store.add([
        _chunk("doc-1", "doc-2"),   # a chunk of doc-2 whose node id is "doc-1"
        _chunk("c1", "doc-1"),
        _chunk("c2", "doc-1"),
        _chunk("c3", "doc-2"),
    ])

    store.delete("doc-1")

    assert _stored(store) == ["c3", "doc-1"]
    (kept,) = store.get_nodes(["doc-1"])
    assert kept.ref_doc_id == "doc-2"


def test_a_node_without_a_source_belongs_to_no_document(make_store):
    store = make_store()
    store.add([text_node("solo"), _chunk("c1", "doc-1")])

    store.delete("solo")

    assert _stored(store) == ["c1", "solo"]
    store.delete_nodes(["solo"])
    assert _stored(store) == ["c1"]


def test_delete_removes_what_simple_vector_store_removes(make_store):
    from llama_index.core.vector_stores import SimpleVectorStore

    nodes = [
        _chunk("doc-1", "doc-2"), _chunk("c1", "doc-1"), _chunk("c2", "doc-2"),
        text_node("doc-2"), text_node("solo"),
    ]
    for index, document in enumerate(("doc-1", "doc-2", "solo", "c1", "doc-9")):
        reference = SimpleVectorStore()
        reference.add(nodes)
        reference.delete(document)
        store = make_store(collection_name=f"docs{index}")
        store.add(nodes)

        store.delete(document)

        assert _stored(store) == sorted(reference.data.embedding_dict), document


def test_deleting_a_document_that_is_not_stored_deletes_nothing(make_store):
    store = make_store()
    store.add([_chunk("c1", "doc-1"), text_node("solo")])

    store.delete("doc-9")
    store.delete("c1")  # a node of doc-1: not a document

    assert _stored(store) == ["c1", "solo"]


def _every_stored_id(store):
    ids, cursor = [], None
    while True:
        nodes, cursor = store.scroll(cursor=cursor)
        ids.extend(node.node_id for node in nodes)
        if cursor is None:
            return ids


def test_a_document_larger_than_a_deletion_batch_loses_every_node_and_no_other(make_store):
    """2,001 nodes: two whole batches of deletions and one node more, among
    the nodes of a neighbour document written between them."""
    store = make_store()
    store.add([_chunk("first", "doc-0")])
    neighbours = ["first"]
    for start in range(0, 2001, 500):
        count = min(500, 2001 - start)
        store.add([_chunk(f"big-{start + i}", "big") for i in range(count)])
        store.add([_chunk(f"next-{start}", "big-2")])
        neighbours.append(f"next-{start}")
    assert len(_every_stored_id(store)) == 2001 + len(neighbours), "control"

    store.delete("big")

    assert sorted(_every_stored_id(store)) == sorted(neighbours)
    assert store.get_collection_info()["point_count"] == len(neighbours)
