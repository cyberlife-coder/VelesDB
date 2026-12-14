"""A graph retriever does not read a failure as "no neighbour".

Before: a traversal that raised anything but a timeout was logged at debug
level and the seeds came back labelled ``graph_expanded``; a neighbour the
vector store failed to return was dropped the same way; a REST server that
answered 404 or 500 was "no results"; and ``expansion_strategy`` was a field
nothing read — ``"depth_first"`` traversed breadth-first.
"""

from __future__ import annotations

import pytest

from langchain_velesdb import GraphQARetriever, GraphRetriever

from velesdb_common.ids import point_id

TEXTS = ["a", "b", "c", "d"]


@pytest.fixture
def store(make_store):
    """Four documents and a graph ``a -> b -> c``, ``a -> d`` over their points."""
    built = make_store()
    built.add_texts(TEXTS, ids=TEXTS)
    db = built._get_db()
    db.create_graph_collection("kg")
    graph = db.get_graph_collection("kg")
    for text in TEXTS:
        graph.upsert_node_payload(point_id(text), {})
    for edge_id, (source, target) in enumerate([("a", "b"), ("b", "c"), ("a", "d")], start=1):
        graph.add_edge(
            {"id": edge_id, "source": point_id(source), "target": point_id(target), "label": "NEXT"}
        )
    return built


def _retriever(store, cls=GraphRetriever, **kwargs):
    kwargs.setdefault("seed_k", 1)
    return cls(vector_store=store, mode="native", graph_collection_name="kg", **kwargs)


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
    object.__setattr__(retriever, "_graph_collection", _Graph(error))

    with pytest.raises(type(error), match=str(error)):
        retriever.invoke("a")


def test_a_timeout_falls_back_to_the_seeds_and_says_so(store):
    retriever = _retriever(store)
    object.__setattr__(retriever, "_graph_collection", _Graph(TimeoutError("slow")))

    docs = retriever.invoke("a")

    assert [d.page_content for d in docs] == ["a"]
    assert docs[0].metadata["retrieval_mode"] == "vector_fallback"


def test_a_timeout_raises_when_the_fallback_is_declined(store):
    retriever = _retriever(store, fallback_on_timeout=False)
    object.__setattr__(retriever, "_graph_collection", _Graph(TimeoutError("slow")))

    with pytest.raises(TimeoutError):
        retriever.invoke("a")


def test_a_neighbour_the_store_fails_to_return_raises(store, monkeypatch):
    retriever = _retriever(store)

    def broken(ids, **kwargs):
        raise OSError("payload store unreadable")

    monkeypatch.setattr(store, "get_by_ids", broken)

    with pytest.raises(OSError, match="payload store unreadable"):
        retriever.invoke("a")


def test_a_neighbour_that_is_not_in_the_store_is_skipped(store):
    store.delete(["b"])

    docs = _retriever(store).invoke("a")

    assert [d.page_content for d in docs] == ["a", "d", "c"]


def test_breadth_first_is_the_default_order(store):
    docs = _retriever(store, cls=GraphQARetriever, deduplicate=False).invoke("a")

    assert sorted(d.page_content for d in docs) == ["a", "b", "c", "d"]


def test_depth_first_asks_the_engine_for_a_depth_first_traversal(store):
    """With room for two neighbours only, the two strategies differ."""
    breadth = _retriever(store, expand_k=3, max_depth=2).invoke("a")
    depth = _retriever(
        store, expand_k=3, max_depth=2, expansion_strategy="depth_first"
    ).invoke("a")

    assert [d.page_content for d in breadth] == ["a", "b", "d"]
    assert [d.page_content for d in depth] == ["a", "b", "c"]


@pytest.mark.parametrize("cls", [GraphRetriever, GraphQARetriever])
def test_an_unknown_expansion_strategy_is_refused(store, cls):
    with pytest.raises(ValueError, match="'breadth_first' or 'depth_first'"):
        _retriever(store, cls=cls, expansion_strategy="random_walk")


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
    retriever = GraphRetriever(vector_store=store, mode="rest", seed_k=1, **kwargs)
    return retriever, calls


@pytest.mark.parametrize("status", [404, 500])
def test_a_rest_traversal_the_server_refused_raises(store, monkeypatch, status):
    retriever, _ = _rest(store, monkeypatch, _Response(status, {"error": "nope"}))

    with pytest.raises(RuntimeError, match=f"HTTP {status}"):
        retriever.invoke("a")


def test_a_rest_traversal_sends_the_strategy_to_the_store_s_collection(store, monkeypatch):
    body = {"results": [{"target_id": str(point_id("c")), "depth": 2, "path": []}]}
    retriever, calls = _rest(
        store, monkeypatch, _Response(200, body), expansion_strategy="depth_first"
    )

    docs = retriever.invoke("a")

    assert [d.page_content for d in docs] == ["a", "c"]
    assert calls[0][0] == "http://localhost:8080/collections/docs/graph/traverse"
    assert calls[0][1]["strategy"] == "dfs"


def test_a_negative_depth_is_refused_by_name(store):
    """Before: the engine's ``OverflowError`` surfaced at the first retrieval."""
    with pytest.raises(ValueError, match="max_depth must be at least 0, got -1"):
        _retriever(store, max_depth=-1)


@pytest.mark.parametrize("cls", [GraphRetriever, GraphQARetriever])
def test_an_unknown_keyword_is_refused_by_name(store, cls):
    """Before: pydantic dropped it — ``bogus=1`` built a retriever (review C-L5)."""
    with pytest.raises(TypeError, match="'bogus'"):
        _retriever(store, cls=cls, bogus=1)


def test_a_misspelt_strategy_is_refused(store):
    with pytest.raises(ValueError, match="expansion_strategy"):
        _retriever(store, expansion_strategy="breadthfirst")


def test_the_module_docstring_names_no_example_that_cannot_run():
    """Its example built ``VelesDBVectorStore(path=..., collection=...)``: no
    embedding, and ``collection=`` is refused. The README blocks, which a test
    runs, are the examples."""
    import langchain_velesdb.graph_retriever as module

    assert "collection=\"docs\"" not in module.__doc__
    assert "README" in module.__doc__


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
        retriever.invoke("a")


@pytest.mark.parametrize("target_id", [True, 2.9, "-5"], ids=["bool", "fraction", "negative"])
def test_a_rest_answer_whose_id_is_not_a_u64_raises(store, monkeypatch, target_id):
    """Before: ``int()`` made ``True`` node 1 and ``2.9`` node 2 (review r2 L4)."""
    body = {"results": [{"target_id": target_id, "depth": 1, "path": []}]}
    retriever, _ = _rest(store, monkeypatch, _Response(200, body))

    with pytest.raises(RuntimeError, match="not a traversal response"):
        retriever.invoke("a")
