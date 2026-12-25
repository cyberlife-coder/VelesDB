"""
Tests for VelesDB Graph operations (EPIC-016/US-030, US-032).

Run with: pytest tests/test_graph.py -v
"""

import pytest

from conftest import _SKIP_NO_BINDINGS

pytestmark = _SKIP_NO_BINDINGS

try:
    from velesdb import GraphStore, StreamingConfig
except (ImportError, AttributeError):
    GraphStore = None  # type: ignore[assignment,misc]
    StreamingConfig = None  # type: ignore[assignment,misc]


class TestGraphStore:
    """Tests for GraphStore class (US-030)."""

    def test_create_graph_store(self):
        """Test GraphStore creation."""
        store = GraphStore()
        assert store is not None
        assert store.edge_count() == 0

    def test_add_edge(self):
        """Test adding an edge."""
        store = GraphStore()
        store.add_edge(
            {"id": 1, "source": 100, "target": 200, "label": "KNOWS"}
        )
        assert store.edge_count() == 1

    def test_add_edge_with_properties(self):
        """Test adding an edge with properties."""
        store = GraphStore()
        store.add_edge(
            {
                "id": 1,
                "source": 100,
                "target": 200,
                "label": "KNOWS",
                "properties": {"since": "2020-01-01", "strength": 0.9},
            }
        )
        assert store.edge_count() == 1
        edges = store.get_edges_by_label("KNOWS")
        assert len(edges) == 1
        props = edges[0]["properties"]
        assert props["since"] == "2020-01-01"
        assert abs(props["strength"] - 0.9) < 1e-9

    def test_get_edges_by_label(self):
        """Test get_edges_by_label (AC-3 from US-030)."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
        store.add_edge({"id": 2, "source": 100, "target": 300, "label": "WORKS_AT"})

        knows_edges = store.get_edges_by_label("KNOWS")
        assert len(knows_edges) == 1
        assert knows_edges[0]["label"] == "KNOWS"

        works_edges = store.get_edges_by_label("WORKS_AT")
        assert len(works_edges) == 1
        assert works_edges[0]["label"] == "WORKS_AT"

        # Non-existent label should return empty list
        empty_edges = store.get_edges_by_label("NONEXISTENT")
        assert len(empty_edges) == 0

    def test_get_outgoing(self):
        """Test getting outgoing edges from a node."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
        store.add_edge({"id": 2, "source": 100, "target": 300, "label": "FOLLOWS"})
        store.add_edge({"id": 3, "source": 200, "target": 300, "label": "KNOWS"})

        outgoing_100 = store.get_outgoing(100)
        assert len(outgoing_100) == 2

        outgoing_200 = store.get_outgoing(200)
        assert len(outgoing_200) == 1

    def test_get_outgoing_edges_alias(self):
        """get_outgoing_edges is a compatibility alias for get_outgoing."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})

        assert store.get_outgoing_edges(100) == store.get_outgoing(100)

    def test_get_incoming(self):
        """Test getting incoming edges to a node."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
        store.add_edge({"id": 2, "source": 300, "target": 200, "label": "FOLLOWS"})

        incoming_200 = store.get_incoming(200)
        assert len(incoming_200) == 2

    def test_get_incoming_edges_alias(self):
        """get_incoming_edges is a compatibility alias for get_incoming."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})

        assert store.get_incoming_edges(200) == store.get_incoming(200)

    def test_add_edge_legacy_positional_signature(self):
        """add_edge(source, target, label, weight) is normalized to a dict edge."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 1, "target": 2, "label": "SEED"})
        store.add_edge({"id": 3, "source": 1, "target": 3, "label": "SEED"})
        store.add_edge(100, 200, "KNOWS", 0.7)

        outgoing = store.get_outgoing_edges(100)
        assert len(outgoing) == 1
        assert outgoing[0]["id"] == 4
        assert outgoing[0]["source"] == 100
        assert outgoing[0]["target"] == 200
        assert outgoing[0]["label"] == "KNOWS"
        assert outgoing[0]["properties"]["weight"] == 0.7

    def test_add_edge_with_an_id_keeps_the_positional_source(self):
        """add_edge(source, target, label, id=n): the positional value is the
        source — it used to be dropped and the edge stored from node 0."""
        store = GraphStore()
        store.add_edge(1, 2, "KNOWS", id=99)
        edge = store.get_edge(99)
        assert (edge["source"], edge["target"], edge["label"]) == (1, 2, "KNOWS")

    def test_add_edge_with_both_an_id_and_a_source_keyword_is_refused(self):
        """add_edge(x, source=s, target=t, id=n) names the id twice; refused."""
        store = GraphStore()
        with pytest.raises(ValueError):
            store.add_edge(5, source=1, target=2, id=99)

    def test_get_outgoing_by_label(self):
        """Test getting outgoing edges filtered by label."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
        store.add_edge({"id": 2, "source": 100, "target": 300, "label": "FOLLOWS"})
        store.add_edge({"id": 3, "source": 100, "target": 400, "label": "KNOWS"})

        knows_from_100 = store.get_outgoing_by_label(100, "KNOWS")
        assert len(knows_from_100) == 2
        for edge in knows_from_100:
            assert edge["label"] == "KNOWS"

    def test_remove_edge(self):
        """Test removing an edge."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})
        assert store.edge_count() == 1

        store.remove_edge(1)
        assert store.edge_count() == 0


class TestStreamingConfig:
    """Tests for StreamingConfig class."""

    def test_default_config(self):
        """Test default StreamingConfig values."""
        config = StreamingConfig()
        assert config.max_depth == 3
        assert config.max_visited == 10000
        assert config.relationship_types is None

    def test_an_unset_depth_is_core_s_default(self):
        """``max_depth=None`` takes core's default, as leaving it out does."""
        assert StreamingConfig(max_depth=None).max_depth == StreamingConfig().max_depth == 3

    def test_custom_config(self):
        """Test custom StreamingConfig values."""
        config = StreamingConfig(max_depth=5, max_visited=500)
        assert config.max_depth == 5
        assert config.max_visited == 500

    def test_relationship_filter(self):
        """Test StreamingConfig with relationship type filter."""
        config = StreamingConfig(
            max_depth=2,
            max_visited=100,
            relationship_types=["KNOWS", "FOLLOWS"],
        )
        assert config.relationship_types == ["KNOWS", "FOLLOWS"]


class TestBfsStreaming:
    """Tests for BFS streaming traversal (US-032)."""

    def test_bfs_streaming_results_capped_by_max_visited(self):
        """``max_visited`` caps the results when ``limit`` is unset."""
        store = GraphStore()

        # Create a graph with many edges
        for i in range(200):
            store.add_edge(
                {"id": i, "source": i, "target": i + 1, "label": "NEXT"}
            )

        config = StreamingConfig(max_depth=100, max_visited=50)
        results = store.traverse_bfs_streaming(0, config)

        # Results should be bounded by max_visited
        assert len(results) <= 50

    def test_bfs_streaming_depth_limited(self):
        """Test BFS streaming respects max_depth."""
        store = GraphStore()

        # Linear chain: 0 -> 1 -> 2 -> 3 -> 4
        for i in range(5):
            store.add_edge(
                {"id": i, "source": i, "target": i + 1, "label": "NEXT"}
            )

        config = StreamingConfig(max_depth=2, max_visited=1000)
        results = store.traverse_bfs_streaming(0, config)

        # Should only reach depth 2
        for result in results:
            assert result.depth <= 2

    def test_bfs_streaming_relationship_filter(self):
        """Test BFS streaming with relationship type filter."""
        store = GraphStore()

        store.add_edge({"id": 1, "source": 0, "target": 1, "label": "KNOWS"})
        store.add_edge({"id": 2, "source": 0, "target": 2, "label": "BLOCKED"})
        store.add_edge({"id": 3, "source": 1, "target": 3, "label": "KNOWS"})

        config = StreamingConfig(
            max_depth=3,
            max_visited=100,
            relationship_types=["KNOWS"],
        )
        results = store.traverse_bfs_streaming(0, config)

        # Should only traverse KNOWS edges
        for result in results:
            assert result.label == "KNOWS"

        # Should have traversed 0->1 and 1->3
        assert len(results) == 2

    def test_bfs_streaming_result_fields(self):
        """Test TraversalResult fields are correct."""
        store = GraphStore()
        store.add_edge({"id": 42, "source": 100, "target": 200, "label": "KNOWS"})

        config = StreamingConfig(max_depth=1, max_visited=10)
        results = store.traverse_bfs_streaming(100, config)

        assert len(results) == 1
        result = results[0]
        assert result.depth == 1
        assert result.source == 100
        assert result.target == 200
        assert result.label == "KNOWS"
        assert result.edge_id == 42

    def test_bfs_streaming_empty_graph(self):
        """Test BFS streaming on empty graph."""
        store = GraphStore()
        config = StreamingConfig(max_depth=3, max_visited=100)
        results = store.traverse_bfs_streaming(0, config)
        assert len(results) == 0

    def test_bfs_streaming_isolated_node(self):
        """Test BFS streaming from isolated node."""
        store = GraphStore()
        store.add_edge({"id": 1, "source": 100, "target": 200, "label": "KNOWS"})

        config = StreamingConfig(max_depth=3, max_visited=100)
        # Start from node 999 which has no edges
        results = store.traverse_bfs_streaming(999, config)
        assert len(results) == 0


class TestDfsTraversal:
    """GraphStore.traverse_dfs runs core's DFS, as traverse_bfs runs core's BFS."""

    @staticmethod
    def _store(edges):
        store = GraphStore()
        for edge_id, source, target, label in edges:
            store.add_edge(
                {"id": edge_id, "source": source, "target": target, "label": label}
            )
        return store

    def test_dfs_walks_depth_first(self):
        """1 -> 2 -> 4, 1 -> 3: node 4 is reached before node 3."""
        store = self._store([(10, 1, 2, "A"), (11, 1, 3, "A"), (12, 2, 4, "A")])

        results = store.traverse_dfs(source=1, max_depth=5)

        assert [(r.target, r.depth, r.source, r.edge_id) for r in results] == [
            (2, 1, 1, 10),
            (4, 2, 2, 12),
            (3, 1, 1, 11),
        ]

    def test_dfs_node_reached_by_two_edges_is_one_result(self):
        """A node is a result once, however many edges lead to it."""
        store = self._store([(10, 1, 2, "A"), (11, 1, 2, "B"), (12, 2, 3, "A")])

        results = store.traverse_dfs(source=1, max_depth=5)

        assert sorted(r.target for r in results) == [2, 3]

    def test_dfs_limit_caps_results_like_bfs(self):
        """``limit`` (``StreamingConfig.max_visited``) caps the results of both."""
        store = self._store([(i, i, i + 1, "NEXT") for i in range(200)])

        dfs = store.traverse_dfs(source=0, max_depth=100, limit=50)
        bfs = store.traverse_bfs(source=0, max_depth=100, limit=50)

        assert len(dfs) == len(bfs) == 50

    def test_dfs_relationship_filter(self):
        """Only edges of the listed types are followed."""
        store = self._store(
            [(1, 0, 1, "KNOWS"), (2, 0, 2, "BLOCKED"), (3, 1, 3, "KNOWS")]
        )

        results = store.traverse_dfs(
            source=0, max_depth=3, relationship_types=["KNOWS"]
        )

        assert [r.target for r in results] == [1, 3]
        assert all(r.label == "KNOWS" for r in results)

    def test_dfs_empty_relationship_list_means_no_filter_like_bfs(self):
        """An empty ``relationship_types`` follows every edge, as BFS does."""
        store = self._store([(1, 0, 1, "KNOWS"), (2, 0, 2, "BLOCKED")])

        dfs = store.traverse_dfs(source=0, max_depth=3, relationship_types=[])
        bfs = store.traverse_bfs(source=0, max_depth=3, relationship_types=[])

        assert sorted(r.target for r in dfs) == sorted(r.target for r in bfs) == [1, 2]


@_SKIP_NO_BINDINGS
class TestTraversalCallingConvention:
    """The three ``GraphStore`` traversals take one calling form.

    ``traverse_bfs`` and ``traverse_dfs`` were keyword-only while
    ``traverse_bfs_streaming`` took ``(start_node, config)``, and the guide
    called all three with a ``StreamingConfig``.
    """

    NAMES = ["traverse_bfs", "traverse_bfs_streaming", "traverse_dfs"]

    @staticmethod
    def _chain():
        from velesdb import GraphStore

        store = GraphStore()
        for edge_id, (source, target) in enumerate([(1, 2), (2, 3), (3, 4)], start=1):
            store.add_edge(
                {"id": edge_id, "source": source, "target": target, "label": "NEXT"}
            )
        return store

    @pytest.mark.parametrize("name", NAMES)
    def test_a_config_is_accepted_positionally(self, name):
        from velesdb import StreamingConfig

        traverse = getattr(self._chain(), name)
        results = traverse(1, StreamingConfig(max_depth=2))
        assert sorted(r.target for r in results) == [2, 3]

    @pytest.mark.parametrize("name", NAMES)
    def test_keyword_options_are_accepted(self, name):
        traverse = getattr(self._chain(), name)
        results = traverse(1, max_depth=2)
        assert sorted(r.target for r in results) == [2, 3]
        assert sorted(r.target for r in traverse(source=1, max_depth=1)) == [2]
        assert len(traverse(1, limit=1)) == 1

    @pytest.mark.parametrize("name", NAMES)
    def test_defaults_are_the_config_defaults(self, name):
        from velesdb import StreamingConfig

        store = self._chain()
        by_default = getattr(store, name)(1)
        by_config = getattr(store, name)(1, StreamingConfig())
        assert [r.target for r in by_default] == [r.target for r in by_config]
        assert sorted(r.target for r in by_default) == [2, 3, 4]

    @pytest.mark.parametrize("name", NAMES)
    def test_a_config_and_keyword_options_together_are_refused(self, name):
        from velesdb import StreamingConfig

        traverse = getattr(self._chain(), name)
        with pytest.raises(TypeError, match="not both"):
            traverse(1, StreamingConfig(max_depth=1), max_depth=2)


@pytest.mark.skipif(GraphStore is None, reason="bindings not built")
def test_graph_store_refuses_bad_arguments_with_value_error():
    """A bad argument is the caller's to fix: ValueError, as everywhere else
    in this binding — these raised RuntimeError."""
    store = GraphStore()
    with pytest.raises(ValueError, match="direction"):
        store.traverse_bfs(source=1, direction="sideways")
    with pytest.raises(ValueError, match="max_depth"):
        store.traverse_bfs(source=1, max_depth=2**40)
