"""A graph retriever does not read a failure as "no neighbour".

Before: a traversal that raised anything but a timeout was logged at debug
level and the seeds came back labelled ``graph_expanded``; a neighbour the
vector store failed to return was dropped the same way; and a REST server
that answered 404 or 500 was "no results".
"""

from __future__ import annotations

import pytest
from llama_index.core import VectorStoreIndex
from llama_index.core.embeddings import MockEmbedding
from llama_index.core.schema import TextNode

from llamaindex_velesdb import GraphRetriever
from velesdb_common.ids import point_id

# Cosine to the MockEmbedding query vector (all 0.5): a is the one seed.
VECTORS = {
    "a": [1.0, 1.0, 1.0, 1.0],
    "b": [1.0, 1.0, 1.0, 0.0],
    "c": [1.0, 1.0, 0.0, 0.0],
    "d": [1.0, 0.0, 0.0, 0.0],
}


@pytest.fixture
def store(make_store):
    """Four nodes and a graph ``a -> b -> c``, ``a -> d`` over their points."""
    built = make_store()
    built.add([TextNode(id_=name, text=name, embedding=vector) for name, vector in VECTORS.items()])
    db = built.client
    db.create_graph_collection("kg")
    graph = db.get_graph_collection("kg")
    for name in VECTORS:
        graph.upsert_node_payload(point_id(name), {})
    for edge_id, (source, target) in enumerate([("a", "b"), ("b", "c"), ("a", "d")], start=1):
        graph.add_edge(
            {"id": edge_id, "source": point_id(source), "target": point_id(target), "label": "NEXT"}
        )
    return built


def _index(store):
    return VectorStoreIndex.from_vector_store(store, embed_model=MockEmbedding(embed_dim=4))


def _retriever(store, **kwargs):
    kwargs.setdefault("seed_k", 1)
    return GraphRetriever(
        index=_index(store), mode="native", graph_collection_name="kg", **kwargs
    )


def _texts(found):
    return [item.node.text for item in found]


class _Graph:
    """A graph collection whose traversals raise ``error``."""

    def __init__(self, error):
        self.error = error

    def traverse_bfs(self, *args, **kwargs):
        raise self.error

    traverse_dfs = traverse_bfs


@pytest.mark.parametrize(
    "error", [RuntimeError("index corrupted"), OSError("disk"), ValueError("bad id")]
)
def test_a_traversal_that_fails_raises(store, error):
    retriever = _retriever(store)
    retriever._graph_collection = _Graph(error)

    with pytest.raises(type(error), match=str(error)):
        retriever.retrieve("q")


def test_a_timeout_falls_back_to_the_seeds_and_says_so(store):
    retriever = _retriever(store)
    retriever._graph_collection = _Graph(TimeoutError("slow"))

    found = retriever.retrieve("q")

    assert _texts(found) == ["a"]
    assert found[0].node.metadata["retrieval_mode"] == "vector_fallback"


def test_a_timeout_raises_when_the_fallback_is_declined(store):
    retriever = _retriever(store, fallback_on_timeout=False)
    retriever._graph_collection = _Graph(TimeoutError("slow"))

    with pytest.raises(TimeoutError):
        retriever.retrieve("q")


def test_a_neighbour_the_store_fails_to_return_raises(store, monkeypatch):
    retriever = _retriever(store)

    def broken(self, int_ids):
        raise OSError("payload store unreadable")

    monkeypatch.setattr(type(store), "get_nodes_by_int_ids", broken)

    with pytest.raises(OSError, match="payload store unreadable"):
        retriever.retrieve("q")


def test_a_neighbour_that_is_not_in_the_store_is_skipped(store):
    store.delete_nodes(["b"])

    assert _texts(_retriever(store).retrieve("q")) == ["a", "d", "c"]


def test_depth_first_asks_the_engine_for_a_depth_first_traversal(store):
    """With room for two neighbours only, the two strategies differ."""
    breadth = _retriever(store, expand_k=3, max_depth=2).retrieve("q")
    depth = _retriever(
        store, expand_k=3, max_depth=2, expansion_strategy="depth_first"
    ).retrieve("q")

    assert _texts(breadth) == ["a", "b", "d"]
    assert _texts(depth) == ["a", "b", "c"]


def test_an_unknown_expansion_strategy_is_refused(store):
    with pytest.raises(ValueError, match="'breadth_first' or 'depth_first'"):
        _retriever(store, expansion_strategy="random_walk")


class _Response:
    def __init__(self, status_code, body):
        self.status_code = status_code
        self.text = str(body)
        self._body = body

    def json(self):
        return self._body


def _rest(store, monkeypatch, response, **kwargs):
    import requests

    calls = []

    def post(url, json=None, timeout=None):
        calls.append((url, json))
        return response

    monkeypatch.setattr(requests, "post", post)
    return GraphRetriever(index=_index(store), mode="rest", seed_k=1, **kwargs), calls


@pytest.mark.parametrize("status", [404, 500])
def test_a_rest_traversal_the_server_refused_raises(store, monkeypatch, status):
    retriever, _ = _rest(store, monkeypatch, _Response(status, {"error": "nope"}))

    with pytest.raises(RuntimeError, match=f"HTTP {status}"):
        retriever.retrieve("q")


def test_a_rest_traversal_goes_to_the_store_s_collection(store, monkeypatch):
    body = {"results": [{"target_id": str(point_id("c")), "depth": 2, "path": []}]}
    retriever, calls = _rest(
        store, monkeypatch, _Response(200, body), expansion_strategy="depth_first"
    )

    assert _texts(retriever.retrieve("q")) == ["a", "c"]
    assert calls[0][0] == "http://localhost:8080/collections/docs/graph/traverse"
    assert calls[0][1]["strategy"] == "dfs"


def test_a_negative_depth_is_refused_by_name(store):
    """Before: the engine's ``OverflowError`` surfaced at the first retrieval."""
    with pytest.raises(ValueError, match="max_depth must be at least 0, got -1"):
        _retriever(store, max_depth=-1)


def test_the_depth_asked_is_the_depth_traversed(store):
    """``a -> b -> c``, ``a -> d``: one hop stops before ``c``, no hop reaches nobody."""
    assert _texts(_retriever(store, max_depth=1).retrieve("q")) == ["a", "b", "d"]
    assert _texts(_retriever(store, max_depth=0).retrieve("q")) == ["a"]


def test_only_the_relationship_types_asked_are_followed(store):
    graph = store.client.get_graph_collection("kg")
    graph.add_edge(
        {"id": 9, "source": point_id("a"), "target": point_id("c"), "label": "CITES"}
    )

    assert _texts(_retriever(store, max_depth=1, rel_types=["CITES"]).retrieve("q")) == ["a", "c"]
    assert _texts(_retriever(store, max_depth=1, rel_types=["NEXT"]).retrieve("q")) == [
        "a", "b", "d",
    ]


def _raw(status, content):
    """A real ``requests.Response`` carrying ``content``."""
    import requests

    response = requests.Response()
    response.status_code = status
    response._content = content
    response.encoding = "utf-8"
    return response


def test_a_rest_answer_that_is_not_json_raises_a_runtime_error(store, monkeypatch):
    """Before: the ``JSONDecodeError`` of ``requests`` escaped (review r2 L4)."""
    retriever, _ = _rest(store, monkeypatch, _raw(200, b"<html>gateway</html>"))

    with pytest.raises(RuntimeError, match="gateway"):
        retriever.retrieve("q")


@pytest.mark.parametrize("target_id", [True, 2.9, "-5"], ids=["bool", "fraction", "negative"])
def test_a_rest_answer_whose_id_is_not_a_u64_raises(store, monkeypatch, target_id):
    """Before: ``int()`` made ``True`` node 1 and ``2.9`` node 2 (review r2 L4)."""
    body = {"results": [{"target_id": target_id, "depth": 1, "path": []}]}
    retriever, _ = _rest(store, monkeypatch, _Response(200, body))

    with pytest.raises(RuntimeError, match="not a traversal response"):
        retriever.retrieve("q")
