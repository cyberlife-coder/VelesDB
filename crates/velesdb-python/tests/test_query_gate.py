"""Tests for the VelesQL / point-read governance gate (issues #1405, #1392).

``test_search_gate.py`` proves the *search* surface honors the control-plane
read gate. This module proves the rest of the Python read surface does too:

* ``Collection.query`` / ``query_ids`` / ``explain_analyze`` — routed through
  ``Database::execute_query`` / ``explain_analyze_query`` (the gated facade),
  not the detached collection leaf (audit F-5.4 / #1392: the leaf has no
  observer reference, so a deny was silently ignored).
* ``Collection.match_query`` — no gated twin returns ``MatchResult``, so the
  binding consults ``authorize_read`` itself (deny ⇒ raise; scope ⇒ fail
  closed, the MATCH leaf takes no metadata filter).
* ``Collection.scroll`` / ``scroll_batch`` / ``get`` — payload-shaped reads:
  deny ⇒ raise, scope ⇒ narrow (scroll AND-composes the scope filter, ``get``
  masks out-of-scope points to ``None``).
* ``Collection.all_ids`` / ``__contains__`` — id-only shapes: deny ⇒ raise,
  scope ⇒ fail closed (no payload to filter on).
* ``PyGraphCollection.query`` / ``match_query`` / ``query_ids`` /
  ``explain_analyze`` — same mechanisms.
* ``PyGraphCollection.schema`` / ``has_embeddings`` / ``__repr__`` — collection
  metadata reads gated the same way (#2589); ``name`` stays ungated like
  ``Collection.name``.
* ``Collection.explain()`` / ``PyGraphCollection.explain()`` are
  ``Database.explain`` of the retargeted statement, gated the same way: the
  plan is calibrated by the collection's statistics, so a denied read must
  refuse rather than leak them.
* With no observer registered, every path behaves exactly as before
  (zero-overhead allow).
"""

import shutil
import tempfile

import pytest

try:
    from velesdb import Database

    VELESDB_AVAILABLE = True
except (ImportError, AttributeError):
    VELESDB_AVAILABLE = False
    Database = None  # type: ignore[assignment,misc]

pytestmark = pytest.mark.skipif(
    not VELESDB_AVAILABLE,
    reason="VelesDB Python bindings not installed. Run: maturin develop",
)

DIM = 4
QUERY = [1.0, 0.0, 0.0, 0.0]


def _deny_reads(event, **fields):
    """Veto every gated *read*; allow lifecycle/notify events through."""
    if event == "query_request":
        return False
    return None


def _scope_to_acme(event, **fields):
    """Allow reads but narrow them to ``tenant == 'acme'``."""
    if event == "query_request":
        return {"filter": "tenant = 'acme'"}
    return None


class _Db:
    """Context-managed temp database, optionally with an observer."""

    def __init__(self, observer=None, observer_strict=False):
        self.observer = observer
        self.observer_strict = observer_strict

    def __enter__(self):
        self.dir = tempfile.mkdtemp()
        self.db = Database(
            self.dir,
            observer=self.observer,
            observer_strict=self.observer_strict,
        )
        return self.db

    def __exit__(self, *exc):
        shutil.rmtree(self.dir, ignore_errors=True)


def _seed(db, name="docs"):
    """Create ``name`` and upsert two tenant-tagged points."""
    collection = db.create_collection(name, dimension=DIM)
    collection.upsert(
        [
            {
                "id": 1,
                "vector": [1.0, 0.0, 0.0, 0.0],
                "payload": {"tenant": "acme", "text": "alpha"},
            },
            {
                "id": 2,
                "vector": [0.9, 0.1, 0.0, 0.0],
                "payload": {"tenant": "other", "text": "beta"},
            },
        ]
    )
    return collection


def _seed_graph(db, name="kg"):
    """Create a graph collection with two tenant-tagged nodes and one edge."""
    graph = db.create_graph_collection(name, dimension=DIM)
    graph.upsert_node(1, {"tenant": "acme", "_labels": ["Doc"]}, [1.0, 0.0, 0.0, 0.0])
    graph.upsert_node(2, {"tenant": "other", "_labels": ["Doc"]}, [0.9, 0.1, 0.0, 0.0])
    graph.add_edge({"id": 1, "source": 1, "target": 2, "label": "REL"})
    return graph


def _ids(results):
    return {r["id"] for r in results}


# ---------------------------------------------------------------------------
# Deny fails closed — Collection VelesQL surface.
# Regression guard for #1392: before the fix these paths hit the detached
# collection leaf, so a deny observer was silently bypassed.
# ---------------------------------------------------------------------------


def test_query_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.query("SELECT * FROM docs LIMIT 10")


def test_query_ids_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.query_ids("SELECT * FROM docs LIMIT 10")


def test_match_query_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.match_query("MATCH (n) RETURN n LIMIT 10")


def test_match_query_with_vector_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.match_query(
                "MATCH (n) RETURN n LIMIT 10", vector=QUERY, threshold=0.1
            )


def test_explain_analyze_deny_fails_closed():
    """EXPLAIN ANALYZE *executes* the query, so it must be gated like one."""
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.explain_analyze("SELECT * FROM docs LIMIT 10")


def test_explain_deny_fails_closed():
    """``explain()`` calibrates the plan with the collection's statistics —
    a denied read must refuse rather than leak them."""
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.explain("SELECT * FROM docs LIMIT 10")


def test_graph_explain_is_gated_like_the_database_plan():
    """``PyGraphCollection.explain()`` is ``Database.explain`` of the
    retargeted statement, so it goes through the same read gate: a denied
    read is refused, as it is on the database."""
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.explain("MATCH (n) RETURN n LIMIT 10")
        with pytest.raises(Exception):
            db.explain("MATCH (n) RETURN n LIMIT 10", params={"_collection": "kg"})


# ---------------------------------------------------------------------------
# Deny fails closed — point-read surface (scroll / get / all_ids / contains).
# ---------------------------------------------------------------------------


def test_scroll_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            list(collection.scroll(batch_size=10))


def test_scroll_batch_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.scroll_batch(batch_size=10)


def test_get_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.get([1, 2])


def test_all_ids_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.all_ids()


def test_all_point_ids_deny_fails_closed():
    """``all_point_ids`` lists the same ids as ``all_ids`` (and more): it
    used to skip the gate and hand a denied caller every id."""
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.all_point_ids()


def test_all_point_ids_scope_fails_closed():
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.all_point_ids()


def test_contains_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            1 in collection


# ---------------------------------------------------------------------------
# Deny fails closed — PyGraphCollection VelesQL surface.
# ---------------------------------------------------------------------------


def test_graph_query_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.query("SELECT * FROM kg LIMIT 10")


def test_graph_match_query_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.match_query("MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 10")


def test_graph_query_ids_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.query_ids("SELECT * FROM kg LIMIT 10")


def test_graph_explain_analyze_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.explain_analyze("SELECT * FROM kg LIMIT 10")


# ---------------------------------------------------------------------------
# Deny fails closed — PyGraphCollection metadata getters (#2589).
# ``schema`` / ``has_embeddings`` read collection state and ``__repr__``
# leaks ``has_embeddings``; each routes through the same read gate as the
# graph reads. ``name`` stays ungated like ``Collection.name``.
# ---------------------------------------------------------------------------


def test_graph_schema_getter_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.schema


def test_graph_has_embeddings_getter_deny_fails_closed():
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.has_embeddings


def test_graph_repr_deny_fails_closed():
    """The facade ``GraphCollection`` adapter has no ``__repr__``, so the
    gated ``PyGraphCollection.__repr__`` (which leaks ``has_embeddings``)
    is exercised on ``._inner`` — the raw binding."""
    with _Db(observer=_deny_reads) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            repr(graph._inner)


def test_graph_metadata_getters_scope_fails_closed():
    """The getters take no metadata filter to narrow, so a scope fails
    closed like every other non-narrowable graph read."""
    with _Db(observer=_scope_to_acme) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.schema
        with pytest.raises(Exception):
            graph.has_embeddings


# ---------------------------------------------------------------------------
# Scope narrows (payload shapes) or fails closed (shapes that cannot carry a
# metadata filter).
# ---------------------------------------------------------------------------


def test_query_scope_narrows():
    with _Db() as db:
        collection = _seed(db)
        ungated = collection.query("SELECT * FROM docs LIMIT 10")
    assert {r["node_id"] for r in ungated} == {1, 2}

    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        scoped = collection.query("SELECT * FROM docs LIMIT 10")
    assert {r["node_id"] for r in scoped} == {1}


def test_query_ids_scope_narrows():
    """The scope filter is AND-composed into the query AST in core, so the
    ids returned are already narrowed — no unscoped id can leak."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        scoped = collection.query_ids("SELECT * FROM docs LIMIT 10")
    assert _ids(scoped) == {1}


def test_match_query_scope_fails_closed():
    """The MATCH leaf takes no metadata filter and ``MatchResult`` has no
    payload to post-filter, so a scoped read must fail closed."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.match_query("MATCH (n) RETURN n LIMIT 10")


def test_explain_analyze_scope_is_refused():
    """EXPLAIN ANALYZE plans before it executes, and a scope cannot narrow a
    plan — the calibrated statistics would leak, so the read gate refuses
    the statement with VELES-009 instead."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        with pytest.raises(Exception, match="scope narrowing is not supported"):
            collection.explain_analyze("SELECT * FROM docs LIMIT 10")


def test_scroll_scope_narrows():
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        batches = list(collection.scroll(batch_size=10))
    points = [p for batch in batches for p in batch]
    assert {p["id"] for p in points} == {1}


def test_scroll_batch_scope_narrows():
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        points, _cursor = collection.scroll_batch(batch_size=10)
    assert {p["id"] for p in points} == {1}


def test_scroll_scope_composes_with_caller_filter():
    """Caller filter AND observer scope: a caller filter matching the
    out-of-scope tenant must yield nothing."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        points, _cursor = collection.scroll_batch(
            batch_size=10,
            filter={"condition": {"type": "eq", "field": "tenant", "value": "other"}},
        )
    assert points == []


def test_get_scope_masks_out_of_scope_points():
    """``get`` keeps id-alignment: out-of-scope points come back ``None``."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        got = collection.get([1, 2])
    assert got[0] is not None and got[0]["id"] == 1
    assert got[1] is None


def test_all_ids_scope_fails_closed():
    """Ids-only shape cannot carry a scope filter — fail closed."""
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.all_ids()


def test_contains_scope_fails_closed():
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            1 in collection


# ---------------------------------------------------------------------------
# No observer ⇒ strictly unchanged behavior (zero-overhead allow contract).
# ---------------------------------------------------------------------------


def test_query_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        results = collection.query("SELECT * FROM docs LIMIT 10")
    assert {r["node_id"] for r in results} == {1, 2}


def test_query_ids_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        results = collection.query_ids("SELECT * FROM docs LIMIT 10")
    assert _ids(results) == {1, 2}


def test_match_query_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        results = collection.match_query("MATCH (n) RETURN n LIMIT 10")
    assert {r["node_id"] for r in results} == {1, 2}


def test_explain_analyze_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        out = collection.explain_analyze("SELECT * FROM docs LIMIT 10")
    assert out["actual_stats"]["actual_rows"] == 2
    assert "plan" in out


def test_scroll_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        batches = list(collection.scroll(batch_size=1))
    points = [p for batch in batches for p in batch]
    assert {p["id"] for p in points} == {1, 2}


def test_point_reads_no_observer_unchanged():
    with _Db() as db:
        collection = _seed(db)
        got = collection.get([1, 2, 99])
        assert got[0]["id"] == 1 and got[1]["id"] == 2 and got[2] is None
        assert sorted(collection.all_ids()) == [1, 2]
        assert 1 in collection
        assert 99 not in collection


def test_graph_no_observer_unchanged():
    with _Db() as db:
        graph = _seed_graph(db)
        rows = graph.query("SELECT * FROM kg LIMIT 10")
        assert len(rows) == 2
        matches = graph.match_query("MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 10")
        assert len(matches) > 0
        ids = graph.query_ids("SELECT * FROM kg LIMIT 10")
        assert _ids(ids) == {1, 2}
        out = graph.explain_analyze("SELECT * FROM kg LIMIT 10")
        assert "plan" in out


def test_graph_match_query_scope_fails_closed():
    with _Db(observer=_scope_to_acme) as db:
        graph = _seed_graph(db)
        with pytest.raises(Exception):
            graph.match_query("MATCH (n) RETURN n LIMIT 10")


def test_graph_metadata_getters_no_observer_unchanged():
    with _Db() as db:
        graph = _seed_graph(db)
        assert graph.name == "kg"
        assert graph.has_embeddings is True
        assert graph.schema is not None
        assert "GraphCollection(" in repr(graph._inner)


# ---------------------------------------------------------------------------
# FROM is nominal: the collection-level VelesQL methods always execute against
# the wrapped collection, whatever the FROM clause names. The detached leaf
# historically ignored FROM, and the LangChain / LlamaIndex adapters rely on
# it (e.g. ``SELECT * FROM vectors`` on a collection with another name), so
# gated routing must preserve this contract — with and without an observer —
# and key the gate on the collection actually read.
# ---------------------------------------------------------------------------


def test_query_from_name_is_nominal():
    with _Db() as db:
        collection = _seed(db)  # collection is named "docs"
        results = collection.query("SELECT * FROM vectors LIMIT 10")
    assert {r["node_id"] for r in results} == {1, 2}


def test_query_ids_from_name_is_nominal():
    with _Db() as db:
        collection = _seed(db)
        results = collection.query_ids("SELECT * FROM vectors LIMIT 10")
    assert _ids(results) == {1, 2}


def test_explain_analyze_from_name_is_nominal():
    with _Db() as db:
        collection = _seed(db)
        out = collection.explain_analyze("SELECT * FROM vectors LIMIT 10")
    assert out["actual_stats"]["actual_rows"] == 2


def test_query_compound_operands_execute_on_wrapped_collection():
    """An operand written with the statement's own nominal name reads the
    wrapped collection; one naming another collection is refused, never
    answered with the wrapped collection's rows."""
    with _Db() as db:
        collection = _seed(db)
        results = collection.query(
            "SELECT * FROM a WHERE tenant = 'acme' "
            "UNION SELECT * FROM a WHERE tenant = 'other'"
        )
        with pytest.raises(Exception, match="'b'"):
            collection.query(
                "SELECT * FROM a WHERE tenant = 'acme' "
                "UNION SELECT * FROM b WHERE tenant = 'other'"
            )
    assert {r["node_id"] for r in results} == {1, 2}


def test_graph_query_from_name_is_nominal():
    with _Db() as db:
        graph = _seed_graph(db)
        rows = graph.query("SELECT * FROM vectors LIMIT 10")
    assert len(rows) == 2


def test_query_deny_fails_closed_with_nominal_from():
    """The gate is keyed on the wrapped collection (the one actually read),
    not on whatever name the FROM clause carries."""
    with _Db(observer=_deny_reads) as db:
        collection = _seed(db)
        with pytest.raises(Exception):
            collection.query("SELECT * FROM vectors LIMIT 10")


def test_query_scope_narrows_with_nominal_from():
    with _Db(observer=_scope_to_acme) as db:
        collection = _seed(db)
        scoped = collection.query("SELECT * FROM vectors LIMIT 10")
    assert {r["node_id"] for r in scoped} == {1}


# ---------------------------------------------------------------------------
# Collection-scoped VelesQL methods run reads only. The retarget rewrites a
# SELECT's FROM; a DDL or DML statement names its own target, so forwarding it
# would let `docs.query(...)` drop or delete from another collection.
# ---------------------------------------------------------------------------

_WRITES_ON_OTHER = [
    "DROP COLLECTION other",
    "DELETE FROM other WHERE id = 1",
    "TRUNCATE COLLECTION other",
]


@pytest.mark.parametrize("statement", _WRITES_ON_OTHER)
@pytest.mark.parametrize("method", ["query", "query_ids", "explain_analyze"])
def test_collection_query_refuses_statements_that_write(method, statement):
    with _Db() as db:
        collection = _seed(db)
        other = _seed(db, name="other")
        with pytest.raises(ValueError, match="execute_query"):
            getattr(collection, method)(statement)
        assert "other" in db.list_collections()
        assert other.get([1])[0] is not None


@pytest.mark.parametrize("statement", _WRITES_ON_OTHER)
@pytest.mark.parametrize("method", ["query", "query_ids", "explain_analyze"])
def test_graph_query_refuses_statements_that_write(method, statement):
    with _Db() as db:
        graph = _seed_graph(db)
        other = _seed(db, name="other")
        with pytest.raises(ValueError, match="execute_query"):
            getattr(graph, method)(statement)
        assert "other" in db.list_collections()
        assert other.get([1])[0] is not None


def test_collection_query_still_runs_reads():
    with _Db() as db:
        collection = _seed(db)
        assert len(collection.query("SELECT * FROM docs LIMIT 10")) == 2
        assert len(collection.query_ids("SELECT * FROM docs LIMIT 10")) == 2
        stats = collection.explain_analyze("SELECT * FROM docs LIMIT 10")["actual_stats"]
        assert stats["actual_rows"] == 2


# ---------------------------------------------------------------------------
# The scoping holds at every level of the statement. Core owns the rule
# (`velesql::read_on_collection`) for every binding that hands out collection
# handles: the top-level FROM was retargeted, but a qualified column, a
# subquery, a self-join, SELECT EDGES and the statement under an EXPLAIN were
# read as written, so the handle read past its own collection or matched
# nothing.
# ---------------------------------------------------------------------------


def _seed_docs_and_other(db):
    """``docs`` holds ids 1 and 2 (n = 1, 2); ``other`` holds id 9 (n = 99)."""
    docs = db.create_collection("docs", dimension=DIM)
    docs.upsert(
        [
            {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"n": 1}},
            {"id": 2, "vector": [0.9, 0.1, 0.0, 0.0], "payload": {"n": 2}},
        ]
    )
    other = db.create_collection("other", dimension=DIM)
    other.upsert([{"id": 9, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"n": 99}}])
    return docs


def test_query_keeps_the_written_from_name_as_an_alias():
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        rows = docs.query_ids("SELECT * FROM kb WHERE kb.n > 1 LIMIT 10")
        placeholder = docs.query_ids("SELECT * FROM vectors WHERE vectors.n > 1 LIMIT 10")
    assert _ids(rows) == {2}
    assert _ids(placeholder) == {2}


def test_query_refuses_a_from_naming_another_collection():
    """A FROM naming no collection is a placeholder for the handle's own; one
    naming another collection read the handle's rows as that one's."""
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        for method in (docs.query, docs.query_ids):
            with pytest.raises(ValueError, match="'other'"):
                method("SELECT * FROM other WHERE other.n > 1 LIMIT 10")


def test_query_subquery_on_the_written_name_reads_the_handle():
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        rows = docs.query_ids(
            "SELECT * FROM kb WHERE n < (SELECT MAX(n) FROM kb) LIMIT 10"
        )
        placeholder = docs.query_ids(
            "SELECT * FROM vectors WHERE n < (SELECT MAX(n) FROM vectors) LIMIT 10"
        )
    # MAX is read on docs (2), not on any collection named as written.
    assert _ids(rows) == {1}
    assert _ids(placeholder) == {1}


def test_query_self_join_on_the_written_name_reads_the_handle():
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        rows = docs.query("SELECT * FROM vectors v JOIN vectors w ON v.id = w.id LIMIT 10")
    assert len(rows) == 2


def test_query_explain_describes_the_read_the_handle_runs():
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        plan = str(docs.query("EXPLAIN SELECT * FROM kb WHERE n > 5 LIMIT 3"))
    assert "docs" in plan
    assert "kb" not in plan


def test_graph_query_select_edges_reads_the_handle():
    with _Db() as db:
        graph = _seed_graph(db)  # kg: edge 1
        elsewhere = db.create_graph_collection("kg2", dimension=DIM)
        elsewhere.upsert_node(7, {"_labels": ["Doc"]}, [1.0, 0.0, 0.0, 0.0])
        elsewhere.upsert_node(8, {"_labels": ["Doc"]}, [0.9, 0.1, 0.0, 0.0])
        elsewhere.add_edge({"id": 5, "source": 7, "target": 8, "label": "REL"})
        rows = graph.query_ids("SELECT EDGES FROM g")
        with pytest.raises(ValueError, match="'kg2'"):
            graph.query_ids("SELECT EDGES FROM kg2")
    assert _ids(rows) == {1}


def test_query_returns_an_aggregation_as_one_row_and_query_ids_refuses_it():
    """`query` returns an aggregation as its one row, not the points it
    counted; `query_ids` returns row ids, which an aggregate's rows have none
    of, so it refuses one rather than invent an id."""
    with _Db() as db:
        docs = _seed_docs_and_other(db)
        assert docs.query("SELECT COUNT(*) FROM kb") == [{"count": 2}]
        with pytest.raises(ValueError, match="aggregation"):
            docs.query_ids("SELECT COUNT(*) FROM kb")
