"""The EXPLAIN contract on the Python binding.

* ``Database.explain`` / ``explain_analyze`` / ``execute_query("EXPLAIN …")``
  answer the one table every surface shares:
  ``conformance/explain_contract_cases.json``
  (``docs/VELESQL_SPEC.md``, EXPLAIN).
* ``Collection.explain`` and ``GraphCollection.explain`` are core's plan of the
  statement retargeted onto the handle: the same dict as
  ``Database.explain`` on that retargeted form, ``params`` included.
"""

import json
import pathlib
import shutil
import tempfile

import pytest

try:
    import velesdb

    VELESDB_AVAILABLE = True
except (ImportError, AttributeError):
    VELESDB_AVAILABLE = False

pytestmark = pytest.mark.skipif(not VELESDB_AVAILABLE, reason="velesdb not built")

TABLE_PATH = (
    pathlib.Path(__file__).resolve().parents[3] / "conformance" / "explain_contract_cases.json"
)
PLAN_KEYS = {
    "tree",
    "estimated_cost_ms",
    "filter_strategy",
    "index_used",
    "cache_hit",
    "plan_reuse_count",
}
# What a plan says, as opposed to how it was obtained (cache bookkeeping).
PLAN_CONTENT = ("tree", "estimated_cost_ms", "filter_strategy", "index_used")


@pytest.fixture
def db():
    """``docs`` and ``other``: points 1..6, ``cat`` a (even) / b (odd),
    ``x = id``, an edge 1 -> 2 labelled ``REL`` in each."""
    path = tempfile.mkdtemp()
    database = velesdb.Database(path)
    for name in ("docs", "other"):
        collection = database.create_collection(name, dimension=4, metric="cosine")
        collection.upsert(
            [
                {
                    "id": i,
                    "vector": [1.0, i * 0.1, 0.0, 0.0],
                    "payload": {"cat": "a" if i % 2 == 0 else "b", "x": i},
                }
                for i in range(1, 7)
            ]
        )
        database.execute_query(f"INSERT EDGE INTO {name} (source = 1, target = 2, label = 'REL')")
    yield database
    shutil.rmtree(path, ignore_errors=True)


def _class(call, refusal=None):
    """The class of an outcome, as the table names it; ``refusal`` are the
    words of an ``invalid`` one."""
    try:
        call()
    except Exception as error:  # noqa: BLE001 - the class is what is under test
        if type(error).__name__ == "CollectionNotFoundError":
            return "missing"
        message = str(error)
        for needle, name in (
            ("parse error", "syntax"),
            ("VELES-038", "unbound"),
            ("EXPLAIN plans a read", "write"),
            ("nothing to plan", "nothing"),
            (refusal, "invalid"),
        ):
            if needle and needle in message:
                return name
        return f"unexpected: {type(error).__name__}: {message}"
    return "ok"


def _case_mismatches(db, case, params):
    """What ``case`` answers on each entry point that the table does not say."""
    sql, name = case["sql"], case["name"]
    entries = {
        "plan": lambda: db.explain(sql, params=params),
        "analyze": lambda: db.explain_analyze(sql, params=params),
        "text": lambda: db.execute_query(f"EXPLAIN {sql}", params),
    }
    got = {entry: _class(call, case.get("refusal")) for entry, call in entries.items()}
    wrong = [
        f"{name} {entry}: {got[entry]}, table says {case[entry]}"
        for entry in entries
        if got[entry] != case[entry]
    ]
    if got["analyze"] == "ok":
        wrong += _rows_mismatch(db, case, params)
    if got["plan"] == "ok":
        wrong += _tree_mismatch(db, case, params)
    return wrong


def _rows_mismatch(db, case, params):
    """``actual_rows`` is the rows the statement returns."""
    if "actual_rows" not in case:
        return []
    stats = db.explain_analyze(case["sql"], params=params)["actual_stats"]
    if stats["actual_rows"] == case["actual_rows"]:
        return []
    return [f"{case['name']} actual_rows: {stats}"]


def _tree_mismatch(db, case, params):
    """The plan tree names every collection the case says it reads."""
    tree = str(db.explain(case["sql"], params=params)["tree"])
    return [
        f"{case['name']} tree does not name {collection}: {tree}"
        for collection in case.get("tree_mentions", [])
        if collection not in tree
    ]


def _writes_seen(db):
    """No case writes: docs keeps its 6 points and no collection appears."""
    names = db.list_collections()
    docs = db.get_collection("docs") if "docs" in names else None
    seen = []
    if docs is None or len(docs.query("SELECT * FROM docs LIMIT 100")) != 6:
        seen.append(f"a case wrote to docs: {names}")
    if "fresh" in names:
        seen.append("a case created the collection fresh")
    return seen


def test_every_entry_point_answers_the_table(db):
    table = json.loads(TABLE_PATH.read_text())
    wrong = []
    for case in table["cases"]:
        wrong += _case_mismatches(db, case, case.get("params", table["default_params"]))
    wrong += _writes_seen(db)
    assert not wrong, "\n".join(wrong)


@pytest.mark.parametrize(
    "written",
    [
        "SELECT * FROM docs WHERE x > 2 LIMIT 3",
        "SELECT * FROM vectors WHERE x > 2 LIMIT 3",
        "SELECT cat, COUNT(*) FROM vectors GROUP BY cat",
        "MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 5",
    ],
)
def test_a_handle_s_explain_is_the_database_plan_of_the_retargeted_statement(db, written):
    plan = db.get_collection("docs").explain(written)
    retargeted = written.replace("FROM vectors", "FROM docs")
    expected = db.explain(retargeted, params={"_collection": "docs"})
    assert set(plan) == PLAN_KEYS
    assert {k: plan[k] for k in PLAN_CONTENT} == {k: expected[k] for k in PLAN_CONTENT}


def test_a_handle_s_explain_reads_the_database_plan_cache(db):
    """A plan the database compiled for a read is the plan the handle's
    explain() reports for the same read, from the same cache."""
    sql = "SELECT * FROM docs WHERE x > 1 LIMIT 2"
    docs = db.get_collection("docs")
    assert docs.explain(sql)["cache_hit"] is False
    db.execute_query(sql)
    assert docs.explain(sql)["cache_hit"] is True


def test_a_handle_read_compiles_the_plan_the_database_read_reuses(db):
    """A handle's read, its ``FROM`` written with a placeholder name, is the
    database's read of the handle's collection: one plan in the cache."""
    db.get_collection("docs").query("SELECT * FROM vectors WHERE x > 2 LIMIT 3")
    assert db.explain("SELECT * FROM docs WHERE x > 2 LIMIT 3")["cache_hit"] is True


def test_a_handle_s_explain_takes_params_like_the_database(db):
    docs = db.get_collection("docs")
    sql = "SELECT * FROM docs WHERE vector NEAR $v LIMIT 2"
    with_params = docs.explain(sql, params={"v": [1.0, 0.0, 0.0, 0.0]})
    without = docs.explain(sql)
    assert set(with_params) == PLAN_KEYS
    # A plan binds no parameter: the plan does not depend on them.
    assert with_params["tree"] == without["tree"]
    assert with_params["tree"] == db.explain(sql, params={"v": [1.0, 0.0, 0.0, 0.0]})["tree"]


def test_a_handle_s_explain_still_shows_an_index_lookup(db):
    db.execute_query("CREATE INDEX ON docs (cat)")
    plan = db.get_collection("docs").explain("SELECT * FROM vectors WHERE cat = 'a' LIMIT 5")
    assert "IndexLookup" in str(plan["tree"])


def test_a_graph_handle_s_explain_is_the_database_plan(db):
    graph = db.create_graph_collection("kg", dimension=4)
    graph.upsert_node(1, {"_labels": ["Doc"]}, [1.0, 0.0, 0.0, 0.0])
    graph.upsert_node(2, {"_labels": ["Doc"]}, [0.9, 0.1, 0.0, 0.0])
    graph.add_edge({"id": 1, "source": 1, "target": 2, "label": "REL"})
    sql = "MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 5"
    plan = graph.explain(sql, params={"unused": 1})
    expected = db.explain(sql, params={"_collection": "kg"})
    assert set(plan) == PLAN_KEYS
    assert {k: plan[k] for k in PLAN_CONTENT} == {k: expected[k] for k in PLAN_CONTENT}
