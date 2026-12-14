"""``delete(ref_doc_id)`` deletes the nodes of that document, and no other.

Before: it deleted every node whose ``ref_doc_id`` matched, and then the
point the document id itself names, whatever that node was: a chunk of
another document whose node id happened to be the deleted document's id
went with it. The LlamaIndex contract is the nodes of the document. A node
written with no source document is its own document: ``delete`` of its
node id still removes it, as before.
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


def test_a_node_without_a_source_is_its_own_document(make_store):
    store = make_store()
    store.add([text_node("solo"), _chunk("c1", "doc-1")])

    store.delete("solo")

    assert _stored(store) == ["c1"]


def test_deleting_a_document_that_is_not_stored_deletes_nothing(make_store):
    store = make_store()
    store.add([_chunk("c1", "doc-1"), text_node("solo")])

    store.delete("doc-9")
    store.delete("c1")  # a node of doc-1: not a document

    assert _stored(store) == ["c1", "solo"]
