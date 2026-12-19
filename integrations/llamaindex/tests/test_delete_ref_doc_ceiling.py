"""delete(ref_doc_id) is one write, never a read the ceiling bounds.

The store deletes a document's nodes with one ``DELETE ... WHERE``
statement, so a database whose ``search.max_results`` is below the
document's node count loses every node — whether the store opened that
database with its own ``config`` or was handed one opened elsewhere.

Run with: pytest tests/test_delete_ref_doc_ceiling.py -v
"""

import pytest

try:
    import velesdb
    from llama_index.core.schema import NodeRelationship, RelatedNodeInfo, TextNode
    from llamaindex_velesdb import VelesDBVectorStore
except ImportError:
    pytest.skip("Dependencies not installed", allow_module_level=True)

_CEILING = 5


def _nodes(doc_id: str, count: int):
    return [
        TextNode(
            text=f"chunk {i} of {doc_id}",
            id_=f"{doc_id}-{i}",
            embedding=[1.0, float(i), 0.5, 0.25],
            relationships={NodeRelationship.SOURCE: RelatedNodeInfo(node_id=doc_id)},
        )
        for i in range(count)
    ]


def test_delete_removes_more_nodes_than_a_ceiling_it_was_not_told(tmp_path):
    """A database opened elsewhere with a ceiling below the node count."""
    path = str(tmp_path / "db")
    store = VelesDBVectorStore(path=path, collection_name="del_injected")
    config = velesdb.VelesConfigOptions(
        search=velesdb.SearchConfigOptions(max_results=_CEILING)
    )
    store._db = velesdb.Database(path, config=config)
    store.add(_nodes("big_doc", 4 * _CEILING) + _nodes("other_doc", 2))

    store.delete("big_doc")

    assert store.get_collection_info()["point_count"] == 2
