import sys

import pytest

from velesdb_common.graph import (
    build_graph_rest_payload,
    is_timeout_exception,
    open_native_graph,
    parse_graph_traverse_response,
    parse_graph_traverse_results,
    traversal_strategy,
    traverse_graph_rest,
)


def test_build_graph_rest_payload_basic():
    payload = build_graph_rest_payload("node-1", max_depth=3, expand_k=10, rel_types=[])
    assert payload["source"] == "node-1"
    assert payload["max_depth"] == 3
    assert payload["limit"] == 20  # expand_k * 2


def test_build_graph_rest_payload_with_rel_types():
    payload = build_graph_rest_payload(
        "node-1", max_depth=2, expand_k=5, rel_types=["KNOWS", "LIKES"]
    )
    assert payload["rel_types"] == ["KNOWS", "LIKES"]


def test_build_graph_rest_payload_empty_rel_types():
    payload = build_graph_rest_payload("node-1", max_depth=1, expand_k=10, rel_types=[])
    # Empty rel_types must be preserved verbatim (docstring: "empty list means
    # all types") — guard against a regression that drops the key or substitutes
    # a non-empty default like ["*"] / None.
    assert "rel_types" in payload
    assert payload["rel_types"] == []
    assert payload["rel_types"] is not None


def test_is_timeout_exception_with_timeout():
    exc = TimeoutError("Connection timed out")
    assert is_timeout_exception(exc) is True


def test_is_timeout_exception_with_other():
    exc = ValueError("Some error")
    assert is_timeout_exception(exc) is False


class _RecordingGraphCollection:
    """Stand-in for the binding's graph collection."""


class _RecordingDatabase:
    """Recording fake for ``velesdb.Database`` capturing constructor calls."""

    calls = []

    def __init__(self, *args, **kwargs):
        type(self).calls.append((args, kwargs))

    def get_graph_collection(self, name):
        # Weak-referenceable, as the binding's graph collection is: the
        # database handle is kept for as long as the graph lives.
        return _RecordingGraphCollection()


@pytest.fixture
def recording_db(monkeypatch):
    """Patch velesdb.Database with a recording fake and reset its call log."""
    velesdb = pytest.importorskip("velesdb")
    _RecordingDatabase.calls = []
    monkeypatch.setattr(velesdb, "Database", _RecordingDatabase)
    return _RecordingDatabase


def test_open_native_graph_forwards_config(tmp_path, recording_db):
    """Issue #1549: a provided config is forwarded verbatim to Database."""
    config = object()  # opaque pass-through payload
    graph = open_native_graph(str(tmp_path), "kg", config=config)
    assert graph is not None
    assert recording_db.calls == [((str(tmp_path),), {"config": config})]


def test_open_native_graph_no_config_call_unchanged(tmp_path, recording_db):
    """Without config the historical Database(path) call is preserved."""
    graph = open_native_graph(str(tmp_path), "kg")
    assert graph is not None
    assert recording_db.calls == [((str(tmp_path),), {})]


class _Response:
    """A ``requests.Response`` stand-in carrying a JSON body."""

    def __init__(self, status_code, body=None):
        self.status_code = status_code
        self._body = body

    def json(self):
        return self._body


# Shaped like the server's ``TraverseResponse``: ids serialised as strings.
_TRAVERSE_BODY = {
    "results": [
        {"target_id": "42", "depth": 1, "path": ["7"]},
        {"target_id": "43", "depth": 2, "path": ["7", "8"]},
    ],
    "has_more": False,
    "stats": {"visited": 3, "depth_reached": 2},
}


def test_given_server_traverse_response_when_parsed_then_int_ids_with_depth():
    assert parse_graph_traverse_results(_Response(200, _TRAVERSE_BODY)) == [(42, 1), (43, 2)]


def test_given_server_traverse_response_when_parsed_for_ids_then_ints():
    assert parse_graph_traverse_response(_Response(200, _TRAVERSE_BODY)) == [42, 43]


@pytest.mark.parametrize("status", [400, 401, 404, 500, 503])
def test_given_error_status_when_parsed_then_it_raises(status):
    """A refused or failed traversal used to be read as "no neighbour"."""
    response = _Response(status, {"error": "collection 'docs' not found"})
    response.text = '{"error": "collection \'docs\' not found"}'

    with pytest.raises(RuntimeError) as failure:
        parse_graph_traverse_results(response)

    assert f"HTTP {status}" in str(failure.value)
    assert "collection 'docs' not found" in str(failure.value)


def test_given_a_strategy_when_payload_built_then_it_is_sent():
    assert build_graph_rest_payload(1, 2, 5, [])["strategy"] == "bfs"
    assert build_graph_rest_payload(1, 2, 5, [], strategy="dfs")["strategy"] == "dfs"


@pytest.mark.parametrize(
    "name, strategy", [("breadth_first", "bfs"), ("depth_first", "dfs")]
)
def test_an_expansion_strategy_names_a_traversal(name, strategy):
    assert traversal_strategy(name) == strategy


@pytest.mark.parametrize("name", ["bfs", "Breadth_First", "random_walk", "", None])
def test_an_unknown_expansion_strategy_is_refused(name):
    with pytest.raises(ValueError, match="'breadth_first' or 'depth_first'"):
        traversal_strategy(name)


class _Requests:
    """Stands in for the ``requests`` module: records the one POST."""

    def __init__(self, response):
        self.response = response
        self.calls = []

    def post(self, url, json=None, timeout=None):
        self.calls.append({"url": url, "json": json, "timeout": timeout})
        return self.response


def _traverse(monkeypatch, collection="docs", response=None, **kwargs):
    fake = _Requests(response or _Response(200, _TRAVERSE_BODY))
    monkeypatch.setitem(sys.modules, "requests", fake)
    found = traverse_graph_rest(
        "http://localhost:8080", collection, 7, max_depth=2, expand_k=5, **kwargs
    )
    return found, fake.calls


def test_rest_traversal_posts_to_the_collection_and_returns_pairs(monkeypatch):
    found, calls = _traverse(monkeypatch, rel_types=["KNOWS"], timeout_ms=250, strategy="dfs")

    assert found == [(42, 1), (43, 2)]
    assert calls == [{
        "url": "http://localhost:8080/collections/docs/graph/traverse",
        "json": {"source": 7, "strategy": "dfs", "max_depth": 2, "limit": 10, "rel_types": ["KNOWS"]},
        "timeout": 0.25,
    }]


@pytest.mark.parametrize("name", ["../admin", "docs/../../x", "docs?x=1", "a b", ""])
def test_rest_traversal_refuses_a_name_that_is_not_a_collection_name(monkeypatch, name):
    """The name went into the URL path as given."""
    from velesdb_common.security import SecurityError

    with pytest.raises(SecurityError):
        _traverse(monkeypatch, collection=name)


def test_rest_traversal_raises_what_the_server_refused(monkeypatch):
    response = _Response(404, {"error": "no such collection"})
    response.text = "no such collection"

    with pytest.raises(RuntimeError, match="HTTP 404"):
        _traverse(monkeypatch, response=response)


def test_rest_traversal_without_requests_names_the_extra(monkeypatch):
    monkeypatch.setitem(sys.modules, "requests", None)

    with pytest.raises(ImportError, match=r"velesdb-common\[rest\]"):
        traverse_graph_rest("http://localhost:8080", "docs", 7, max_depth=2, expand_k=5)


def test_the_rest_extra_declares_requests():
    import pathlib

    pyproject = (pathlib.Path(__file__).parents[1] / "pyproject.toml").read_text(encoding="utf-8")

    assert 'rest = ["requests' in pyproject


# ---------------------------------------------------------------------------
# native traversal and the bounds of an expansion
# ---------------------------------------------------------------------------


class _RecordingGraph:
    def __init__(self):
        self.calls = []

    def traverse_bfs(self, source_id, **kwargs):
        self.calls.append(("bfs", source_id, kwargs))
        return [{"target_id": 2, "depth": 1}, {"target_id": 3, "depth": 2}]

    def traverse_dfs(self, source_id, **kwargs):
        self.calls.append(("dfs", source_id, kwargs))
        return []


def test_a_native_traversal_asks_the_engine_for_what_the_caller_asked():
    from velesdb_common.graph import traverse_graph_native

    graph = _RecordingGraph()

    pairs = traverse_graph_native(graph, 1, max_depth=3, expand_k=5, rel_types=["KNOWS"])
    traverse_graph_native(graph, 7, max_depth=1, expand_k=2, strategy="dfs")

    assert pairs == [(2, 1), (3, 2)]
    assert graph.calls == [
        ("bfs", 1, {"max_depth": 3, "limit": 10, "rel_types": ["KNOWS"]}),
        ("dfs", 7, {"max_depth": 1, "limit": 4, "rel_types": []}),
    ]


def test_the_bounds_of_an_expansion_that_mean_something_pass():
    from velesdb_common.graph import validate_expansion

    validate_expansion(1, 1, 0)
    validate_expansion(3, 10, 2)


@pytest.mark.parametrize(
    "bounds, message",
    [
        ((0, 10, 2), "seed_k must be at least 1"),
        ((3, 0, 2), "expand_k must be at least 1"),
        ((3, 10, -1), "max_depth must be at least 0, got -1"),
    ],
)
def test_a_bound_that_means_nothing_is_refused_by_name(bounds, message):
    from velesdb_common.graph import validate_expansion

    with pytest.raises(ValueError, match=message):
        validate_expansion(*bounds)


@pytest.mark.parametrize(
    "body",
    [{"unexpected": 1}, {"results": None}, {"results": "x"}, [], {"results": [{"depth": 1}]}],
    ids=["no-results", "null-results", "text-results", "a-list", "no-target"],
)
def test_a_200_body_that_is_not_a_traversal_raises(body):
    """Before: a 200 body without ``results`` was read as "no neighbour" (review L4)."""
    with pytest.raises(RuntimeError, match="not a traversal response"):
        parse_graph_traverse_results(_Response(200, body))


def test_an_empty_traversal_is_no_neighbour():
    assert parse_graph_traverse_results(_Response(200, {"results": []})) == []
