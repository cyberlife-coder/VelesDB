"""Every collection a statement reads, on the engine's own parse.

``ParsedStatement.read_collections()`` is core's AST walk, the boundary a
client that keeps a statement to one collection asks instead of re-lexing
the text: keywords glued to the next word (``SELECTid``, ``UNIONSELECT``,
``JOINother``) and arrows (``<--``) parse as the engine reads them. A
collection handle's ``query``, ``explain`` and ``match_query`` refuse a
statement that reads another collection, and never answer for it by reading
their own rows in its place.
"""

import shutil
import tempfile

import pytest

from velesdb import Database, VelesQL

DIM = 2

READS = [
    ("SELECT * FROM own WHERE x = (SELECTid FROM other)", ["own", "other"]),
    ("SELECT * FROM own WHERE x = 1 UNIONSELECT * FROM other", ["own", "other"]),
    ("SELECT * FROM own WHERE x = 1 EXCEPTSELECT * FROM other", ["own", "other"]),
    ("SELECT * FROM own LIMIT 5UNION SELECT * FROM other", ["own", "other"]),
    ("SELECT * FROM own AS o JOINother ON o.id = other.id", ["own", "other"]),
    (
        "SELECT * FROM own WHERE n <= (SELECTCOUNT(*) FROM other WHERE pin > 3) LIMIT 10",
        ["own", "other"],
    ),
    (
        "SELECT cat, COUNT(*) FROM own GROUP BY cat "
        "HAVING COUNT(*) > (SELECT COUNT(*) FROM other)",
        ["own", "other"],
    ),
    ("MATCH (a@other) RETURN a", ["other"]),
    ("MATCH (a)<--(b@other) RETURN b LIMIT 10", ["other"]),
    ("MATCH (a) WHERE a.x = (SELECTid FROM other) RETURN a", ["other"]),
    ("MATCH (a)<--(b) RETURN a LIMIT 5", []),
    ("SELECTEDGES FROM own", ["own"]),
    ("SELECT * FROM own LIMIT 5", ["own"]),
]


@pytest.mark.parametrize("statement,expected", READS)
def test_read_collections_is_the_engine_s_reading(statement, expected):
    assert VelesQL.parse(statement).read_collections() == expected


@pytest.mark.parametrize(
    "statement", ["SELECTEDGES FROM own", "LET a = 1 SELECT EDGES FROM own"]
)
def test_select_edges_is_no_dml_write(statement):
    assert VelesQL.parse(statement).is_dml() is False


def test_a_write_is_dml():
    assert VelesQL.parse("DELETE FROM own WHERE id = 1").is_dml() is True


@pytest.fixture
def db():
    path = tempfile.mkdtemp()
    database = Database(path)
    own = database.create_collection("own", dimension=DIM, metric="cosine")
    own.upsert(
        [
            {"id": i, "vector": [1.0, float(i)], "payload": {"n": i, "cat": "a"}}
            for i in range(1, 6)
        ]
    )
    other = database.create_collection("other", dimension=DIM, metric="cosine")
    other.upsert(
        [{"id": 100, "vector": [1.0, 0.5], "payload": {"pin": 4242, "n": 99}}]
    )
    yield database
    shutil.rmtree(path, ignore_errors=True)


OTHER_READS = [
    "SELECT * FROM own WHERE n = 1 UNION SELECT * FROM other",
    "SELECT * FROM own WHERE n = 1 UNIONSELECT * FROM other",
    "SELECT * FROM own AS o JOINother ON o.id = other.id",
    "SELECT * FROM own WHERE n <= (SELECTCOUNT(*) FROM other WHERE pin > 3) LIMIT 10",
    "SELECT cat, COUNT(*) FROM own GROUP BY cat HAVING COUNT(*) > (SELECT COUNT(*) FROM other)",
]


@pytest.mark.parametrize("statement", OTHER_READS)
@pytest.mark.parametrize("method", ["query", "explain"])
def test_a_handle_refuses_a_read_of_another_collection(db, statement, method):
    own = db.get_collection("own")
    with pytest.raises(ValueError, match="'other'"):
        getattr(own, method)(statement)


@pytest.mark.parametrize(
    "statement",
    [
        "MATCH (a@other) RETURN a",
        "MATCH (a)<--(b@other) RETURN b LIMIT 10",
        "MATCH (b)<--(a) WHERE b.n <= (SELECT COUNT(*) FROM other WHERE pin > 0) RETURN a, b",
    ],
)
def test_a_handle_s_match_refuses_another_collection(db, statement):
    own = db.get_collection("own")
    with pytest.raises(ValueError, match="'other'"):
        own.match_query(statement)
    with pytest.raises(ValueError, match="'other'"):
        own.query(statement)


def test_a_union_on_the_handle_s_own_name_keeps_both_branches(db):
    own = db.get_collection("own")
    rows = own.query("SELECT * FROM own WHERE n = 1 UNION SELECT * FROM own WHERE n = 2")
    assert sorted(r["node_id"] for r in rows) == [1, 2]
    nominal = own.query(
        "SELECT * FROM vectors WHERE n = 1 UNION SELECT * FROM vectors WHERE n = 3"
    )
    assert sorted(r["node_id"] for r in nominal) == [1, 3]


def test_the_database_still_reads_across_collections(db):
    rows = db.execute_query("SELECT * FROM own WHERE n = 1 UNION SELECT * FROM other")
    assert len(rows) == 2


@pytest.mark.parametrize("method", ["query", "explain"])
@pytest.mark.parametrize(
    "statement",
    [
        "DESCRIBE COLLECTION other",
        "SHOW COLLECTIONS",
        "SELECT * FROM other LIMIT 3",
    ],
)
def test_a_handle_reads_no_other_collection_by_name(db, method, statement):
    own = db.get_collection("own")
    with pytest.raises(ValueError, match="other|SHOW"):
        getattr(own, method)(statement)


def test_a_handle_describes_its_own_collection(db):
    own = db.get_collection("own")
    rows = own.query("DESCRIBE COLLECTION own")
    assert rows, "DESCRIBE of the handle's own collection returned nothing"
    assert VelesQL.parse("DESCRIBE COLLECTION other").read_collections() == ["other"]


def test_a_placeholder_from_stays_nominal(db):
    own = db.get_collection("own")
    assert len(own.query("SELECT * FROM vectors LIMIT 2")) == 2


@pytest.mark.parametrize("statement", ["DESCRIBE COLLECTION own", "SHOW COLLECTIONS"])
def test_explain_has_nothing_to_plan_for_introspection(db, statement):
    own = db.get_collection("own")
    with pytest.raises(ValueError, match="nothing to plan|SHOW"):
        own.explain(statement)


def test_explain_is_read_only(db):
    own = db.get_collection("own")
    with pytest.raises(ValueError):
        own.explain("DELETE FROM own WHERE n = 1")
    assert len(own.query("SELECT * FROM own LIMIT 10")) == 5


@pytest.mark.parametrize(
    "statement", ["SELECT COUNT(*) FROM own", "SELECT cat, COUNT(*) FROM own GROUP BY cat"]
)
def test_query_ids_refuses_an_aggregation(db, statement):
    own = db.get_collection("own")
    with pytest.raises(ValueError, match="aggregation"):
        own.query_ids(statement)


def test_a_graph_handle_plans_its_own_reads_alone(db):
    graph = db.create_graph_collection("g")
    for statement in ["SHOW COLLECTIONS", "DESCRIBE COLLECTION own", "SELECT * FROM own LIMIT 1"]:
        with pytest.raises(ValueError, match="own|SHOW|nothing to plan"):
            graph.explain(statement)
    with pytest.raises(ValueError):
        graph.explain("DELETE FROM g WHERE id = 1")
    with pytest.raises(ValueError, match="aggregation"):
        graph.query_ids("SELECT COUNT(*) FROM g")
